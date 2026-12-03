use crate::model::{Digest, ObjectVersion};
use crate::store::RetainedStore;
use anyhow::{bail, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Replicates immutable objects across multiple independent `RetainedStore` cloud backends
/// (for example, S3/MinIO + Google Cloud Storage simultaneously).
pub struct MultiRetainedStore {
    backends: Vec<(String, Arc<dyn RetainedStore>)>,
}

impl MultiRetainedStore {
    pub fn new(backends: Vec<(String, Arc<dyn RetainedStore>)>) -> Result<Self> {
        if backends.is_empty() {
            bail!("MultiRetainedStore requires at least one backend");
        }
        Ok(Self { backends })
    }

    fn parse_versions(raw: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for part in raw.split('|') {
            if let Some((name, ver)) = part.split_once('=') {
                if !name.is_empty() && !ver.is_empty() {
                    map.insert(name.to_string(), ver.to_string());
                }
            }
        }
        map
    }

    fn encode_versions(map: &BTreeMap<String, String>) -> String {
        map.iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join("|")
    }
}

#[async_trait]
impl RetainedStore for MultiRetainedStore {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion> {
        let mut set = tokio::task::JoinSet::new();
        for (name, store) in &self.backends {
            let name = name.clone();
            let store = Arc::clone(store);
            let digest = digest.clone();
            let payload = data.to_vec();
            set.spawn(async move {
                let ver = store.put(&digest, &payload).await?;
                Ok::<(String, String), anyhow::Error>((name, ver.version))
            });
        }
        let mut versions = BTreeMap::new();
        while let Some(res) = set.join_next().await {
            let (name, ver) = res??;
            versions.insert(name, ver);
        }
        Ok(ObjectVersion {
            version: Self::encode_versions(&versions),
        })
    }

    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>> {
        let parsed = Self::parse_versions(&version.version);
        let mut last_err = None;
        for (name, store) in &self.backends {
            if let Some(ver) = parsed.get(name) {
                match store
                    .read(digest, &ObjectVersion { version: ver.clone() })
                    .await
                {
                    Ok(bytes) => return Ok(bytes),
                    Err(e) => last_err = Some(e),
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no backend had a readable version")))
    }

    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()> {
        let parsed = Self::parse_versions(&version.version);
        let mut set = tokio::task::JoinSet::new();
        for (name, store) in &self.backends {
            let Some(ver) = parsed.get(name) else {
                bail!("missing version for backend {}", name);
            };
            let store = Arc::clone(store);
            let digest = digest.clone();
            let ov = ObjectVersion {
                version: ver.clone(),
            };
            set.spawn(async move { store.verify(&digest, &ov).await });
        }
        while let Some(res) = set.join_next().await {
            res??;
        }
        Ok(())
    }
}
