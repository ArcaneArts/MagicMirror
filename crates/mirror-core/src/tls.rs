use crate::http_util::detect_lan_ip;
use crate::model::hash_bytes;
use anyhow::{bail, Result};
use axum::Router;
use hyper::body::Incoming;
use hyper::Request;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as ConnBuilder;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use std::fs;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;
use tower::Service;

#[derive(Debug, Clone)]
pub struct TlsIdentity {
    pub cert_pem: String,
    pub key_pem: String,
    /// Formatted as `sha256:<64-lowercase-hex>`.
    pub fingerprint: String,
}

fn ensure_crypto_provider() -> Arc<CryptoProvider> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let _ = rustls::crypto::ring::default_provider().install_default();
    provider
}

pub fn fingerprint_der(der: &[u8]) -> String {
    format!("sha256:{}", hash_bytes(der).as_str())
}

/// Load or generate a persistent self-signed ECDSA certificate + private key (mode 0600) in `dir`.
pub fn ensure_self_signed_identity(dir: &Path, extra_sans: &[String]) -> Result<TlsIdentity> {
    fs::create_dir_all(dir)?;
    let cert_path = dir.join("tls-cert.pem");
    let key_path = dir.join("tls-key.pem");

    if cert_path.is_file() && key_path.is_file() {
        let cert_pem = fs::read_to_string(&cert_path)?;
        let key_pem = fs::read_to_string(&key_path)?;
        if let Ok((certs, _)) = parse_pem_pair(&cert_pem, &key_pem) {
            if let Some(leaf) = certs.first() {
                return Ok(TlsIdentity {
                    cert_pem,
                    key_pem,
                    fingerprint: fingerprint_der(leaf.as_ref()),
                });
            }
        }
    }

    let mut sans = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    if let Some(lan_ip) = detect_lan_ip() {
        if !sans.contains(&lan_ip) {
            sans.push(lan_ip);
        }
    }
    for s in extra_sans {
        if !s.is_empty() && !sans.contains(s) {
            sans.push(s.clone());
        }
    }

    let certified = rcgen::generate_simple_self_signed(sans)?;
    let cert_der = certified.cert.der().as_ref().to_vec();
    let cert_pem = certified.cert.pem();
    let key_pem = certified.key_pair.serialize_pem();
    let fingerprint = fingerprint_der(&cert_der);

    // Atomic write with strict 0600 permissions on private key.
    let tmp_key = dir.join(".tls-key.pem.tmp");
    fs::write(&tmp_key, &key_pem)?;
    let _ = fs::set_permissions(&tmp_key, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp_key, &key_path)?;

    let tmp_cert = dir.join(".tls-cert.pem.tmp");
    fs::write(&tmp_cert, &cert_pem)?;
    let _ = fs::set_permissions(&tmp_cert, fs::Permissions::from_mode(0o644));
    fs::rename(&tmp_cert, &cert_path)?;

    Ok(TlsIdentity {
        cert_pem,
        key_pem,
        fingerprint,
    })
}

fn parse_pem_pair(
    cert_pem: &str,
    key_pem: &str,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let mut cert_reader = BufReader::new(cert_pem.as_bytes());
    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut cert_reader).collect::<std::result::Result<Vec<_>, _>>()?;
    if certs.is_empty() {
        bail!("no certificates in PEM");
    }
    let mut key_reader = BufReader::new(key_pem.as_bytes());
    let key = rustls_pemfile::private_key(&mut key_reader)?
        .ok_or_else(|| anyhow::anyhow!("no private key in PEM"))?;
    Ok((certs, key))
}

pub fn server_acceptor(identity: &TlsIdentity) -> Result<TlsAcceptor> {
    let provider = ensure_crypto_provider();
    let (certs, key) = parse_pem_pair(&identity.cert_pem, &identity.key_pem)?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Serve an Axum `Router` over TLS until `shutdown` signals `true`.
pub async fn serve_axum_tls(
    listener: TcpListener,
    router: Router,
    acceptor: TlsAcceptor,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    loop {
        let accepted = tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    return Ok(());
                }
                continue;
            }
            res = listener.accept() => res,
        };
        let (stream, _) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(error = %err, "TLS accept error");
                continue;
            }
        };
        let acceptor = acceptor.clone();
        let router = router.clone();
        tokio::spawn(async move {
            let Ok(tls_stream) = acceptor.accept(stream).await else {
                return;
            };
            let io = TokioIo::new(tls_stream);
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let mut r = router.clone();
                async move { r.call(req).await }
            });
            let _ = ConnBuilder::new(TokioExecutor::new())
                .serve_connection(io, service)
                .await;
        });
    }
}

#[derive(Debug)]
struct PinnedFingerprintVerifier {
    expected_sha256: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedFingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        let actual = fingerprint_der(end_entity.as_ref());
        let matches: bool = actual
            .as_bytes()
            .ct_eq(self.expected_sha256.as_bytes())
            .into();
        if matches {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::General(format!(
                "pinned certificate fingerprint mismatch (expected {}, got {})",
                self.expected_sha256, actual
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Build a `reqwest::Client` that verifies the peer certificate against an exact `sha256:<hex>` fingerprint.
pub fn build_pinned_http_client(expected_fingerprint: &str) -> Result<reqwest::Client> {
    let normalized = expected_fingerprint.trim().to_lowercase();
    if !normalized.starts_with("sha256:") || normalized.len() != 7 + 64 {
        bail!("invalid pinned certificate fingerprint");
    }
    let provider = ensure_crypto_provider();
    let verifier = Arc::new(PinnedFingerprintVerifier {
        expected_sha256: normalized,
        provider: provider.clone(),
    });
    let tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(30))
        .use_preconfigured_tls(tls_config)
        .build()?)
}
