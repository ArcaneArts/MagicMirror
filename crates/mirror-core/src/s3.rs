use crate::http_util::{build_http_client, valid_loopback_url};
use crate::model::{hash_bytes, Digest, ObjectVersion};
use crate::store::RetainedStore;
use anyhow::{bail, Result};
use async_trait::async_trait;
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use md5::Md5;
use reqwest::Method;
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::BTreeMap;
use std::net::{IpAddr, ToSocketAddrs};
use url::Url;

type HmacSha256 = Hmac<Sha256>;

const REGION: &str = "us-east-1";
const SERVICE: &str = "s3";

#[derive(Debug, Clone)]
pub struct S3Store {
    client: reqwest::Client,
    endpoint: String,
    host_header: String,
    bucket: String,
    access: String,
    secret: String,
}

impl S3Store {
    pub fn open(endpoint: &str, bucket: &str, access: &str, secret: &str) -> Result<Self> {
        let parsed = Url::parse(endpoint)?;
        let scheme = parsed.scheme();
        if parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || (parsed.path() != "" && parsed.path() != "/")
            || endpoint.ends_with('/')
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || (scheme != "https" && !valid_loopback_url(endpoint))
        {
            bail!("S3 endpoint must be HTTPS or numeric loopback HTTP");
        }
        if bucket.is_empty() || access.is_empty() || secret.is_empty() {
            bail!("S3 bucket and local or provisioned credentials are required");
        }
        let host = parsed.host_str().unwrap();
        let host_header = match parsed.port() {
            Some(p) => format!("{}:{}", host, p),
            None => host.to_string(),
        };
        Ok(Self {
            client: build_http_client(),
            endpoint: endpoint.to_string(),
            host_header,
            bucket: bucket.to_string(),
            access: access.to_string(),
            secret: secret.to_string(),
        })
    }

    pub async fn initialize(&self) -> Result<()> {
        let path = format!("/{}", self.bucket);
        let mut headers = BTreeMap::new();
        headers.insert(
            "x-amz-bucket-object-lock-enabled".to_string(),
            "true".to_string(),
        );
        let resp = self
            .signed_request(Method::PUT, &path, &[], headers, &[])
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("create bucket failed (HTTP {}): {}", status.as_u16(), body);
        }
        Ok(())
    }

    pub async fn remove_version(
        &self,
        digest: &Digest,
        version: &ObjectVersion,
    ) -> Result<(u16, String)> {
        let path = format!("/{}/{}", self.bucket, object_key(digest));
        let query = vec![("versionId".to_string(), version.version.clone())];
        let resp = self
            .signed_request(Method::DELETE, &path, &query, BTreeMap::new(), &[])
            .await?;
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        Ok((status, body))
    }

    async fn signed_request(
        &self,
        method: Method,
        path: &str,
        query: &[(String, String)],
        mut extra_headers: BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<reqwest::Response> {
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = hex::encode(Sha256::digest(body));

        extra_headers.insert("host".to_string(), self.host_header.clone());
        extra_headers.insert("x-amz-content-sha256".to_string(), payload_hash.clone());
        extra_headers.insert("x-amz-date".to_string(), amz_date.clone());

        let canonical_uri = uri_encode(path, false);
        let mut sorted_query: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (uri_encode(k, true), uri_encode(v, true)))
            .collect();
        sorted_query.sort();
        let canonical_query = sorted_query
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join("&");

        let mut canonical_headers = String::new();
        let mut signed_header_names = Vec::new();
        for (k, v) in &extra_headers {
            let lk = k.to_ascii_lowercase();
            canonical_headers.push_str(&lk);
            canonical_headers.push(':');
            canonical_headers.push_str(v.trim());
            canonical_headers.push('\n');
            signed_header_names.push(lk);
        }
        let signed_headers = signed_header_names.join(";");
        let canonical_request = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            method.as_str(),
            canonical_uri,
            canonical_query,
            canonical_headers,
            signed_headers,
            payload_hash
        );
        let scope = format!("{}/{}/{}/aws4_request", date_stamp, REGION, SERVICE);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{}\n{}\n{}",
            amz_date,
            scope,
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );
        let k_date = hmac_sha256(format!("AWS4{}", self.secret).as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, REGION.as_bytes());
        let k_service = hmac_sha256(&k_region, SERVICE.as_bytes());
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
            self.access, scope, signed_headers, signature
        );

        let full_url = if query.is_empty() {
            format!("{}{}", self.endpoint, canonical_uri)
        } else {
            let qs = query
                .iter()
                .map(|(k, v)| {
                    if v.is_empty() {
                        uri_encode(k, true)
                    } else {
                        format!("{}={}", uri_encode(k, true), uri_encode(v, true))
                    }
                })
                .collect::<Vec<_>>()
                .join("&");
            format!("{}{}?{}", self.endpoint, canonical_uri, qs)
        };

        let mut req = self.client.request(method, full_url);
        for (k, v) in &extra_headers {
            if k != "host" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
        req = req.header("Authorization", authorization);
        if !body.is_empty() {
            req = req.body(body.to_vec());
        }
        Ok(req.send().await?)
    }
}

#[async_trait]
impl RetainedStore for S3Store {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion> {
        if data.len() > (16 << 20) || &hash_bytes(data) != digest {
            bail!("invalid S3 object bytes");
        }
        let path = format!("/{}/{}", self.bucket, object_key(digest));
        let md5_b64 = base64::engine::general_purpose::STANDARD.encode(Md5::digest(data));
        let mut headers = BTreeMap::new();
        headers.insert("content-md5".to_string(), md5_b64);
        headers.insert("if-none-match".to_string(), "*".to_string());
        headers.insert("x-amz-object-lock-legal-hold".to_string(), "ON".to_string());

        let resp = self
            .signed_request(Method::PUT, &path, &[], headers, data)
            .await?;
        let status = resp.status();
        let version = if status.is_success() {
            resp.headers()
                .get("x-amz-version-id")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        } else if status.as_u16() == 412 {
            let head = self
                .signed_request(Method::HEAD, &path, &[], BTreeMap::new(), &[])
                .await?;
            if !head.status().is_success() {
                bail!("S3 stat after PreconditionFailed returned HTTP {}", head.status().as_u16());
            }
            head.headers()
                .get("x-amz-version-id")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        } else {
            let body = resp.text().await.unwrap_or_default();
            bail!("S3 PUT failed (HTTP {}): {}", status.as_u16(), body);
        };
        let obj_ver = ObjectVersion { version };
        self.verify(digest, &obj_ver).await?;
        Ok(obj_ver)
    }

    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>> {
        if !digest.valid() || version.version.is_empty() || version.version == "null" {
            bail!("an exact object version is required");
        }
        let path = format!("/{}/{}", self.bucket, object_key(digest));
        let query = vec![("versionId".to_string(), version.version.clone())];
        let resp = self
            .signed_request(Method::GET, &path, &query, BTreeMap::new(), &[])
            .await?;
        if !resp.status().is_success() {
            bail!("S3 GET failed with HTTP {}", resp.status().as_u16());
        }
        let returned_version = resp
            .headers()
            .get("x-amz-version-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if returned_version != version.version {
            bail!("unexpected S3 version");
        }
        let data = resp.bytes().await?;
        if data.len() > (16 << 20) || &hash_bytes(&data) != digest {
            bail!("S3 version checksum mismatch");
        }
        Ok(data.to_vec())
    }

    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()> {
        let _ = self.read(digest, version).await?;
        let path = format!("/{}/{}", self.bucket, object_key(digest));
        let query = vec![
            ("legal-hold".to_string(), String::new()),
            ("versionId".to_string(), version.version.clone()),
        ];
        let resp = self
            .signed_request(Method::GET, &path, &query, BTreeMap::new(), &[])
            .await?;
        if !resp.status().is_success() {
            bail!("S3 GetObjectLegalHold failed (HTTP {})", resp.status().as_u16());
        }
        let xml = resp.text().await?;
        if !xml.contains("<Status>ON</Status>") {
            bail!("object {} does not have a legal hold", digest);
        }
        Ok(())
    }
}

pub fn object_key(digest: &Digest) -> String {
    format!("objects/sha256/{}", digest.as_str())
}

pub fn s3_eligible_for_external_placement(endpoint: &str) -> bool {
    let Ok(parsed) = Url::parse(endpoint) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let port = parsed.port().unwrap_or(443);
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    let ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
    if ips.is_empty() {
        return false;
    }
    let local_ips = local_interface_ips();
    for ip in ips {
        if ip.is_loopback() || ip.is_unspecified() || is_link_local(ip) {
            return false;
        }
        if local_ips.contains(&ip) {
            return false;
        }
    }
    true
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn local_interface_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    unsafe {
        let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut addrs) != 0 {
            return out;
        }
        let mut cur = addrs;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() {
                let family = (*ifa.ifa_addr).sa_family as i32;
                if family == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let octets = u32::from_be(sin.sin_addr.s_addr).to_be_bytes();
                    out.push(IpAddr::V4(std::net::Ipv4Addr::from(octets)));
                } else if family == libc::AF_INET6 {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    out.push(IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr)));
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(addrs);
    }
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC can take key of any size");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let keep = matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && byte == b'/');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}
