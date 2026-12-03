use crate::coordinator::{Receipt, DEFAULT_REPO_ID};
use crate::http_util::Client;
use crate::model::{
    AnnounceRequest, Chunk, ChunkSourcesResponse, CreateInviteRequest, CreateInviteResponse,
    CreateRepoRequest, Digest, Entry, HealthResponse, InviteRecord, JoinRequest, JoinResponse,
    MemberView, Proposal, RepoActivity, RepoAvailability, RepoConfig, RepoHistoryResponse,
    ResolveConflictRequest, RestoreRevisionRequest, Snapshot, UpdateMemberRequest,
    UpdateRepoRequest,
};
use anyhow::Result;

/// Typed client for every Magic Mirror coordinator HTTP endpoint.
///
/// Prefer `CoordinatorClient` over assembling raw `/v1/...` route strings manually.
#[derive(Debug, Clone)]
pub struct CoordinatorClient {
    client: Client,
}

impl CoordinatorClient {
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            client: Client::new(url, secret),
        }
    }

    /// Create a client pinned to a specific TLS certificate fingerprint (`sha256:<hex>`).
    /// If `cert_fingerprint` is empty, uses the standard pooled client.
    pub fn new_pinned(
        url: impl Into<String>,
        secret: impl Into<String>,
        cert_fingerprint: &str,
    ) -> Result<Self> {
        if cert_fingerprint.trim().is_empty() {
            return Ok(Self::new(url, secret));
        }
        let http = crate::tls::build_pinned_http_client(cert_fingerprint)?;
        Ok(Self {
            client: Client::with_http_client(url, secret, http),
        })
    }

    pub fn from_client(client: Client) -> Self {
        Self { client }
    }

    pub fn raw(&self) -> &Client {
        &self.client
    }

    pub fn repo<'a>(&'a self, repo_id: &'a str) -> RepoClient<'a> {
        RepoClient {
            client: &self.client,
            repo_id: if repo_id.is_empty() {
                DEFAULT_REPO_ID
            } else {
                repo_id
            },
        }
    }

    pub async fn health(&self) -> Result<HealthResponse> {
        self.client.get_json("/v1/health").await
    }

    pub async fn list_repos(&self) -> Result<Vec<RepoConfig>> {
        self.client.get_json("/v1/repos").await
    }

    pub async fn create_repo(&self, req: &CreateRepoRequest) -> Result<RepoConfig> {
        self.client.post_json("/v1/repos", req).await
    }

    pub async fn get_repo(&self, repo_id: &str) -> Result<RepoConfig> {
        self.client
            .get_json(&format!("/v1/repos/{}", repo_id))
            .await
    }

    pub async fn update_repo(
        &self,
        repo_id: &str,
        req: &UpdateRepoRequest,
    ) -> Result<RepoConfig> {
        self.client
            .patch_json(&format!("/v1/repos/{}", repo_id), req)
            .await
    }

    pub async fn join(&self, req: &JoinRequest) -> Result<JoinResponse> {
        self.client.post_json("/v1/join", req).await
    }
}

/// Repository-scoped view of a [`CoordinatorClient`].
#[derive(Debug, Clone, Copy)]
pub struct RepoClient<'a> {
    client: &'a Client,
    repo_id: &'a str,
}

impl<'a> RepoClient<'a> {
    fn route(&self, suffix: &str) -> String {
        if self.repo_id == DEFAULT_REPO_ID {
            format!("/v1/{}", suffix)
        } else {
            format!("/v1/repos/{}/{}", self.repo_id, suffix)
        }
    }

    fn scoped_route(&self, suffix: &str) -> String {
        format!("/v1/repos/{}/{}", self.repo_id, suffix)
    }

    pub async fn snapshot(&self) -> Result<Snapshot> {
        self.client.get_json(&self.route("snapshot")).await
    }

    pub async fn projection(&self) -> Result<Snapshot> {
        self.client.get_json(&self.route("projection")).await
    }

    pub async fn commit(&self, proposal: &Proposal) -> Result<Receipt> {
        self.client.post_json(&self.route("commit"), proposal).await
    }

    pub async fn upload_chunk(&self, digest: &Digest, data: Vec<u8>) -> Result<()> {
        self.client
            .post_bytes(&self.scoped_route(&format!("chunks/{}", digest)), data)
            .await
    }

    pub async fn download_chunk(&self, revision: &str, chunk: &Chunk) -> Result<Vec<u8>> {
        self.client
            .get_object(
                &self.route(&format!("objects/{}/{}", revision, chunk.digest)),
                chunk,
            )
            .await
    }

    pub async fn chunk_sources(&self, revision: &str) -> Result<ChunkSourcesResponse> {
        self.client
            .get_json(&self.route(&format!("chunk-sources/{}", revision)))
            .await
    }

    pub async fn download_file(&self, revision: &str) -> Result<Vec<u8>> {
        self.client
            .get_bytes(&self.route(&format!("files/{}", revision)))
            .await
    }

    pub async fn verify_protection(&self, revision: &str) -> Result<Entry> {
        self.client
            .get_json(&self.route(&format!("protection/{}", revision)))
            .await
    }

    pub async fn verify_protection_by_content(
        &self,
        path: &str,
        digest: &Digest,
        size: i64,
    ) -> Result<Entry> {
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("path", path)
            .append_pair("digest", digest.as_str())
            .append_pair("size", &size.to_string());
        let route = format!("{}?{}", self.route("protection-match"), qs.finish());
        self.client.get_json(&route).await
    }

    pub async fn announce(&self, revisions: Vec<String>) -> Result<serde_json::Value> {
        self.client
            .post_json(&self.scoped_route("announce"), &AnnounceRequest { revisions })
            .await
    }

    pub async fn unannounce(&self) -> Result<serde_json::Value> {
        self.client
            .post_json(&self.scoped_route("unannounce"), &serde_json::json!({}))
            .await
    }

    pub async fn availability(&self) -> Result<RepoAvailability> {
        self.client
            .get_json(&self.scoped_route("availability"))
            .await
    }

    pub async fn activity(&self) -> Result<RepoActivity> {
        self.client.get_json(&self.scoped_route("activity")).await
    }

    pub async fn history(&self, path_filter: Option<&str>) -> Result<RepoHistoryResponse> {
        let route = match path_filter {
            Some(p) if !p.is_empty() => {
                let mut qs = url::form_urlencoded::Serializer::new(String::new());
                qs.append_pair("path", p);
                format!("{}?{}", self.scoped_route("history"), qs.finish())
            }
            _ => self.scoped_route("history"),
        };
        self.client.get_json(&route).await
    }

    pub async fn restore_revision(&self, path: &str, revision: &str) -> Result<Entry> {
        self.client
            .post_json(
                &self.scoped_route("restore"),
                &RestoreRevisionRequest {
                    path: path.to_string(),
                    revision: revision.to_string(),
                },
            )
            .await
    }

    pub async fn resolve_conflict(
        &self,
        conflict_path: &str,
        strategy: &str,
    ) -> Result<Snapshot> {
        self.client
            .post_json(
                &self.scoped_route("conflicts/resolve"),
                &ResolveConflictRequest {
                    conflict_path: conflict_path.to_string(),
                    strategy: strategy.to_string(),
                },
            )
            .await
    }

    pub async fn create_invite(&self, req: &CreateInviteRequest) -> Result<CreateInviteResponse> {
        self.client
            .post_json(&self.scoped_route("invites"), req)
            .await
    }

    pub async fn list_invites(&self) -> Result<Vec<InviteRecord>> {
        self.client.get_json(&self.scoped_route("invites")).await
    }

    pub async fn revoke_invite(&self, code: &str) -> Result<()> {
        self.client
            .delete_empty(&self.scoped_route(&format!("invites/{}", code)))
            .await
    }

    pub async fn list_members(&self) -> Result<Vec<MemberView>> {
        self.client.get_json(&self.scoped_route("members")).await
    }

    pub async fn update_member(
        &self,
        device_id: &str,
        req: &UpdateMemberRequest,
    ) -> Result<MemberView> {
        self.client
            .patch_json(&self.scoped_route(&format!("members/{}", device_id)), req)
            .await
    }

    pub async fn delete_member(&self, device_id: &str) -> Result<()> {
        self.client
            .delete_empty(&self.scoped_route(&format!("members/{}", device_id)))
            .await
    }
}
