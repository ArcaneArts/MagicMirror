use crate::model::{hash_bytes, Chunk};
use anyhow::{bail, Result};
use axum::http::HeaderMap;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::net::{IpAddr, UdpSocket};
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub secret: String,
    #[serde(default)]
    pub peer: String,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub principal: String,
    #[serde(default, rename = "deviceName")]
    pub device_name: String,
    #[serde(default, rename = "hostId")]
    pub host_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub repos: Vec<String>,
}

impl Device {
    pub fn effective_role(&self) -> &str {
        if !self.role.is_empty() {
            return &self.role;
        }
        if self.write {
            "write"
        } else {
            "read"
        }
    }

    pub fn can_write(&self) -> bool {
        !self.revoked && (self.write || matches!(self.role.as_str(), "write" | "admin"))
    }

    pub fn is_admin(&self) -> bool {
        !self.revoked && self.role == "admin"
    }

    pub fn can_access_repo(&self, repo_id: &str) -> bool {
        !self.revoked && (self.repos.is_empty() || self.repos.iter().any(|r| r == repo_id))
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    pub url: String,
    pub secret: String,
    http: reqwest::Client,
}

pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

impl Client {
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into().trim_end_matches('/').to_string(),
            secret: secret.into(),
            http: build_http_client(),
        }
    }

    pub async fn get_json<R: DeserializeOwned>(&self, route: &str) -> Result<R> {
        let resp = self
            .http
            .get(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let reason = String::from_utf8_lossy(&bytes);
            bail!("GET {}: HTTP {}: {}", route, status.as_u16(), reason.trim());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn post_json<B: Serialize, R: DeserializeOwned>(
        &self,
        route: &str,
        body: &B,
    ) -> Result<R> {
        let mut req = self.http.post(format!("{}{}", self.url, route)).json(body);
        if !self.secret.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.secret));
        }
        let resp = req.send().await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let reason = String::from_utf8_lossy(&bytes);
            bail!("POST {}: HTTP {}: {}", route, status.as_u16(), reason.trim());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn patch_json<B: Serialize, R: DeserializeOwned>(
        &self,
        route: &str,
        body: &B,
    ) -> Result<R> {
        let resp = self
            .http
            .patch(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .json(body)
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let reason = String::from_utf8_lossy(&bytes);
            bail!(
                "PATCH {}: HTTP {}: {}",
                route,
                status.as_u16(),
                reason.trim()
            );
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn delete_empty(&self, route: &str) -> Result<()> {
        let resp = self
            .http
            .delete(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.bytes().await.unwrap_or_default();
            let reason = String::from_utf8_lossy(&bytes);
            bail!(
                "DELETE {}: HTTP {}: {}",
                route,
                status.as_u16(),
                reason.trim()
            );
        }
        Ok(())
    }

    pub async fn post_bytes(&self, route: &str, data: Vec<u8>) -> Result<()> {
        let resp = self
            .http
            .post(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .header("Content-Type", "application/octet-stream")
            .body(data)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.bytes().await.unwrap_or_default();
            let reason = String::from_utf8_lossy(&bytes);
            bail!(
                "POST {}: HTTP {}: {}",
                route,
                status.as_u16(),
                reason.trim()
            );
        }
        Ok(())
    }

    pub async fn get_object(&self, route: &str, chunk: &Chunk) -> Result<Vec<u8>> {
        let resp = self
            .http
            .get(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let reason = String::from_utf8_lossy(&bytes);
            bail!("GET {}: HTTP {}: {}", route, status.as_u16(), reason.trim());
        }
        verify_chunk_bytes(&bytes, chunk)?;
        Ok(bytes.to_vec())
    }
}

pub fn verify_chunk_bytes(bytes: &[u8], chunk: &Chunk) -> Result<()> {
    if bytes.len() != chunk.size || hash_bytes(bytes) != chunk.digest {
        bail!("invalid bytes for chunk {}", chunk.digest);
    }
    Ok(())
}

pub fn valid_loopback_url(value: &str) -> bool {
    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_none()
        || (parsed.path() != "" && parsed.path() != "/")
        || value.ends_with('/')
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_unwrapped = host.trim_start_matches('[').trim_end_matches(']');
    match host_unwrapped.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// Accept loopback HTTP, LAN/VPN HTTP, or HTTPS endpoints (no userinfo, path, query, or fragment).
pub fn valid_endpoint_url(value: &str) -> bool {
    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || (parsed.path() != "" && parsed.path() != "/")
        || value.ends_with('/')
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    if parsed.scheme() == "http" && parsed.port().is_none() {
        return false;
    }
    true
}

pub fn authorized(headers: &HeaderMap, secret: &str) -> bool {
    if secret.len() < 32 {
        return false;
    }
    let Some(val) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let expected = format!("Bearer {}", secret);
    val.as_bytes().ct_eq(expected.as_bytes()).into()
}

pub fn local_host_id() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..len]).trim().to_string();
        if !name.is_empty() {
            return format!("host-{}", &hash_bytes(name.as_bytes()).0[..16]);
        }
    }
    "host-local".to_string()
}

pub fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    let addr = sock.local_addr().ok()?;
    if addr.ip().is_loopback() || addr.ip().is_unspecified() {
        return None;
    }
    Some(addr.ip().to_string())
}
