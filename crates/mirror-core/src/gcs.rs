use crate::http_util::{build_http_client, valid_loopback_url};
use crate::model::{hash_bytes, Digest, ObjectVersion};
use crate::s3::{object_key, s3_eligible_for_external_placement};
use crate::store::RetainedStore;
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde::Deserialize;
use url::Url;

pub const DEFAULT_GCS_ENDPOINT: &str = "https://storage.googleapis.com";

#[derive(Debug, Clone)]
pub struct GcsStore {
    client: reqwest::Client,
    endpoint: String,
    bucket: String,
    bearer_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GcsObjectMeta {
    generation: Option<String>,
    #[serde(default)]
    temporary_hold: bool,
    #[serde(default)]
    event_based_hold: bool,
    #[serde(default)]
    retention_expiration_time: Option<String>,
}

impl GcsStore {
    pub fn open(endpoint: &str, bucket: &str, bearer_token: &str) -> Result<Self> {
        let endpoint = if endpoint.trim().is_empty() {
            DEFAULT_GCS_ENDPOINT
        } else {
            endpoint.trim().trim_end_matches('/')
        };
        let parsed = Url::parse(endpoint)?;
        if parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || (parsed.scheme() != "https" && !valid_loopback_url(endpoint))
        {
            bail!("GCS endpoint must be HTTPS or numeric loopback HTTP");
        }
        if bucket.is_empty() {
            bail!("GCS bucket is required");
        }
        Ok(Self {
            client: build_http_client(),
            endpoint: endpoint.to_string(),
            bucket: bucket.to_string(),
            bearer_token: bearer_token.to_string(),
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.bearer_token.is_empty() {
            req
        } else {
            req.header("Authorization", format!("Bearer {}", self.bearer_token))
        }
    }

    async fn fetch_meta(&self, key: &str, generation: Option<&str>) -> Result<GcsObjectMeta> {
        let encoded_key = encode_gcs_component(key);
        let url = match generation {
            Some(gen) => format!(
                "{}/storage/v1/b/{}/o/{}?generation={}",
                self.endpoint,
                encode_gcs_component(&self.bucket),
                encoded_key,
                encode_gcs_component(gen)
            ),
            None => format!(
                "{}/storage/v1/b/{}/o/{}",
                self.endpoint,
                encode_gcs_component(&self.bucket),
                encoded_key
            ),
        };
        let resp = self.apply_auth(self.client.get(url)).send().await?;
        if !resp.status().is_success() {
            bail!("GCS metadata GET failed (HTTP {})", resp.status().as_u16());
        }
        Ok(resp.json().await?)
    }

    async fn enable_temporary_hold(&self, key: &str, generation: &str) -> Result<()> {
        let encoded_key = encode_gcs_component(key);
        let url = format!(
            "{}/storage/v1/b/{}/o/{}?generation={}",
            self.endpoint,
            encode_gcs_component(&self.bucket),
            encoded_key,
            encode_gcs_component(generation)
        );
        let resp = self
            .apply_auth(
                self.client
                    .patch(url)
                    .json(&serde_json::json!({ "temporaryHold": true })),
            )
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "GCS temporaryHold PATCH failed (HTTP {}): {}",
                status.as_u16(),
                body
            );
        }
        Ok(())
    }
}

#[async_trait]
impl RetainedStore for GcsStore {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion> {
        if data.len() > (16 << 20) || &hash_bytes(data) != digest {
            bail!("invalid GCS object bytes");
        }
        let key = object_key(digest);
        let upload_url = format!(
            "{}/upload/storage/v1/b/{}/o?uploadType=media&name={}&ifGenerationMatch=0",
            self.endpoint,
            encode_gcs_component(&self.bucket),
            encode_gcs_component(&key)
        );
        let resp = self
            .apply_auth(
                self.client
                    .post(upload_url)
                    .header("Content-Type", "application/octet-stream")
                    .body(data.to_vec()),
            )
            .send()
            .await?;
        let status = resp.status();
        let generation = if status.is_success() {
            let meta: GcsObjectMeta = resp.json().await?;
            meta.generation
                .ok_or_else(|| anyhow::anyhow!("GCS upload response missing generation"))?
        } else if status.as_u16() == 412 {
            let meta = self.fetch_meta(&key, None).await?;
            meta.generation
                .ok_or_else(|| anyhow::anyhow!("existing GCS object missing generation"))?
        } else {
            let body = resp.text().await.unwrap_or_default();
            bail!("GCS upload failed (HTTP {}): {}", status.as_u16(), body);
        };

        self.enable_temporary_hold(&key, &generation).await?;
        let version = ObjectVersion {
            version: generation,
        };
        self.verify(digest, &version).await?;
        Ok(version)
    }

    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>> {
        if !digest.valid() || version.version.is_empty() {
            bail!("an exact GCS generation is required");
        }
        let key = object_key(digest);
        let url = format!(
            "{}/storage/v1/b/{}/o/{}?generation={}&alt=media",
            self.endpoint,
            encode_gcs_component(&self.bucket),
            encode_gcs_component(&key),
            encode_gcs_component(&version.version)
        );
        let resp = self.apply_auth(self.client.get(url)).send().await?;
        if !resp.status().is_success() {
            bail!("GCS read failed (HTTP {})", resp.status().as_u16());
        }
        let data = resp.bytes().await?;
        if data.len() > (16 << 20) || &hash_bytes(&data) != digest {
            bail!("GCS object checksum mismatch");
        }
        Ok(data.to_vec())
    }

    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()> {
        let _ = self.read(digest, version).await?;
        let key = object_key(digest);
        let meta = self.fetch_meta(&key, Some(&version.version)).await?;
        if meta.generation.as_deref() != Some(version.version.as_str()) {
            bail!("GCS generation mismatch");
        }
        let retained = meta.temporary_hold
            || meta.event_based_hold
            || meta.retention_expiration_time.is_some();
        if !retained {
            bail!("GCS object {} has no active hold or retention policy", digest);
        }
        Ok(())
    }
}

pub fn gcs_eligible_for_external_placement(endpoint: &str) -> bool {
    let ep = if endpoint.trim().is_empty() {
        DEFAULT_GCS_ENDPOINT
    } else {
        endpoint.trim()
    };
    s3_eligible_for_external_placement(ep)
}

fn encode_gcs_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let keep = matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}
