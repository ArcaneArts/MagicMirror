use crate::model::{hash_bytes, Chunk};
use anyhow::{bail, Result};
use axum::http::HeaderMap;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::net::IpAddr;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub secret: String,
    #[serde(default)]
    pub peer: String,
    #[serde(default)]
    pub write: bool,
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
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

impl Client {
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into(),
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
        let resp = self
            .http
            .post(format!("{}{}", self.url, route))
            .header("Authorization", format!("Bearer {}", self.secret))
            .json(body)
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let reason = String::from_utf8_lossy(&bytes);
            bail!(
                "POST {}: HTTP {}: {}",
                route,
                status.as_u16(),
                reason.trim()
            );
        }
        Ok(serde_json::from_slice(&bytes)?)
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
