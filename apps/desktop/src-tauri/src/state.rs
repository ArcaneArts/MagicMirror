use anyhow::Result;
use mirror_core::http_util::{valid_loopback_url, Client};
use mirror_core::model::Snapshot;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
    pub id: String,
    pub principal: String,
    pub device_name: String,
    pub role: String,
    pub peer_url: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncGroup {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub backends: Vec<String>,
    pub min_independent_copies: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub coordinator_url: String,
    pub device_token: String,
    pub quiet_settle_seconds: u32,
    pub default_min_copies: u32,
    pub start_minimized_to_tray: bool,
    pub launch_at_login: bool,
    pub quiesced_git_enabled: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            coordinator_url: "http://127.0.0.1:8100".to_string(),
            device_token: String::new(),
            quiet_settle_seconds: 2,
            default_min_copies: 1,
            start_minimized_to_tray: true,
            launch_at_login: false,
            quiesced_git_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopState {
    pub paused: bool,
    pub memberships: Vec<Membership>,
    pub groups: Vec<SyncGroup>,
    pub settings: AppSettings,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            paused: false,
            memberships: vec![
                Membership {
                    id: "alpha".into(),
                    principal: "cyberpwn".into(),
                    device_name: "Primary Workstation".into(),
                    role: "admin".into(),
                    peer_url: "http://127.0.0.1:8101".into(),
                    status: "active".into(),
                },
                Membership {
                    id: "finder".into(),
                    principal: "cyberpwn".into(),
                    device_name: "Finder On-Demand View".into(),
                    role: "read".into(),
                    peer_url: String::new(),
                    status: "active".into(),
                },
            ],
            groups: vec![SyncGroup {
                id: "grp-default".into(),
                name: "Primary Workspace".into(),
                root_path: "~/development/workspace".into(),
                mode: "on-demand".into(),
                backends: vec!["Local Peer".into(), "MinIO / S3".into()],
                min_independent_copies: 1,
                enabled: true,
            }],
            settings: AppSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveCoordinatorStatus {
    pub connected: bool,
    pub sequence: u64,
    pub total_files: usize,
    pub protected_files: usize,
    pub pending_protection: Vec<String>,
    pub conflicts: Vec<String>,
    pub projection_available: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    pub state: DesktopState,
    pub live: LiveCoordinatorStatus,
}

pub struct StateStore {
    path: PathBuf,
    state: DesktopState,
}

impl StateStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let state = if path.exists() {
            let raw = fs::read(&path)?;
            serde_json::from_slice(&raw).unwrap_or_default()
        } else {
            DesktopState::default()
        };
        let mut store = Self { path, state };
        store.enforce_safety_floors();
        Ok(store)
    }

    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("MagicMirror")
            .join("desktop-state.json")
    }

    pub fn state(&self) -> DesktopState {
        self.state.clone()
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<DesktopState> {
        self.state.paused = paused;
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn upsert_membership(&mut self, member: Membership) -> Result<DesktopState> {
        if let Some(existing) = self.state.memberships.iter_mut().find(|m| m.id == member.id) {
            *existing = member;
        } else {
            self.state.memberships.push(member);
        }
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn remove_membership(&mut self, id: &str) -> Result<DesktopState> {
        self.state.memberships.retain(|m| m.id != id);
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn upsert_group(&mut self, mut group: SyncGroup) -> Result<DesktopState> {
        group.min_independent_copies = group.min_independent_copies.max(1);
        if let Some(existing) = self.state.groups.iter_mut().find(|g| g.id == group.id) {
            *existing = group;
        } else {
            self.state.groups.push(group);
        }
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn remove_group(&mut self, id: &str) -> Result<DesktopState> {
        self.state.groups.retain(|g| g.id != id);
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn save_settings(&mut self, settings: AppSettings) -> Result<DesktopState> {
        self.state.settings = settings;
        self.enforce_safety_floors();
        self.persist()?;
        Ok(self.state.clone())
    }

    fn enforce_safety_floors(&mut self) {
        self.state.settings.quiet_settle_seconds = self.state.settings.quiet_settle_seconds.max(1);
        self.state.settings.default_min_copies = self.state.settings.default_min_copies.max(1);
        for group in &mut self.state.groups {
            group.min_independent_copies = group.min_independent_copies.max(1);
        }
    }

    fn persist(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_vec_pretty(&self.state)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, encoded)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub async fn fetch_live_status(settings: &AppSettings) -> LiveCoordinatorStatus {
    if settings.device_token.len() < 32 {
        return LiveCoordinatorStatus {
            error: Some(
                "Configure a 32+ character device token in Settings to stream live coordinator status."
                    .into(),
            ),
            ..Default::default()
        };
    }
    if !valid_loopback_url(&settings.coordinator_url) {
        return LiveCoordinatorStatus {
            error: Some("Coordinator URL must be a numeric loopback HTTP endpoint in v1.".into()),
            ..Default::default()
        };
    }
    let client = Client::new(&settings.coordinator_url, &settings.device_token);
    let head: Snapshot = match client.get_json("/v1/snapshot").await {
        Ok(s) => s,
        Err(err) => {
            return LiveCoordinatorStatus {
                error: Some(format!("Coordinator unreachable: {}", err)),
                ..Default::default()
            };
        }
    };
    let (projection, projection_available) = match client.get_json::<Snapshot>("/v1/projection").await {
        Ok(proj) => (Some(proj), true),
        Err(_) => (None, false),
    };

    let mut total_files = 0usize;
    let mut protected_files = 0usize;
    let mut pending_protection = Vec::new();
    let mut conflicts = Vec::new();

    for (path, entry) in &head.entries {
        if entry.manifest.is_none() {
            continue;
        }
        total_files += 1;
        if entry.conflict {
            conflicts.push(path.clone());
        }
        let is_projected = projection
            .as_ref()
            .and_then(|p| p.entries.get(path))
            .map(|p| p.revision == entry.revision)
            .unwrap_or(false);
        if is_projected {
            protected_files += 1;
        } else if projection_available {
            pending_protection.push(path.clone());
        }
    }
    pending_protection.sort();
    conflicts.sort();

    LiveCoordinatorStatus {
        connected: true,
        sequence: head.sequence,
        total_files,
        protected_files,
        pending_protection,
        conflicts,
        projection_available,
        error: if projection_available {
            None
        } else {
            Some("Connected to peer coordinator (no external cloud provider configured).".into())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_state_store_persistence_and_safety_floors() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        let mut store = StateStore::open(&path).unwrap();

        let state = store
            .upsert_group(SyncGroup {
                id: "grp-zero".into(),
                name: "Test".into(),
                root_path: "/tmp/test".into(),
                mode: "on-demand".into(),
                backends: vec!["Local Peer".into()],
                min_independent_copies: 0,
                enabled: true,
            })
            .unwrap();
        let grp = state.groups.iter().find(|g| g.id == "grp-zero").unwrap();
        assert_eq!(grp.min_independent_copies, 1, "must enforce offload floor >= 1");

        store
            .upsert_membership(Membership {
                id: "laptop".into(),
                principal: "cyberpwn".into(),
                device_name: "MacBook Air".into(),
                role: "write".into(),
                peer_url: "http://127.0.0.1:8105".into(),
                status: "active".into(),
            })
            .unwrap();
        store.set_paused(true).unwrap();

        let reloaded = StateStore::open(&path).unwrap();
        assert!(reloaded.state().paused);
        assert!(reloaded.state().memberships.iter().any(|m| m.id == "laptop"));
        assert!(reloaded.state().groups.iter().any(|g| g.id == "grp-zero"));
    }

    #[tokio::test]
    async fn test_fetch_live_status_requires_token_and_loopback() {
        let missing = fetch_live_status(&AppSettings::default()).await;
        assert!(!missing.connected);
        assert!(missing.error.is_some());

        let bad_url = fetch_live_status(&AppSettings {
            coordinator_url: "https://example.com".into(),
            device_token: "a".repeat(32),
            ..Default::default()
        })
        .await;
        assert!(!bad_url.connected);
        assert!(bad_url.error.unwrap().contains("loopback"));
    }

    #[tokio::test]
    async fn test_fetch_live_status_parses_snapshot_projection_and_conflicts() {
        use axum::{routing::get, Json, Router};
        use mirror_core::model::{hash_bytes, Entry, Manifest};
        use std::collections::BTreeMap;
        use tokio::net::TcpListener;

        let manifest = Manifest {
            digest: hash_bytes(b"ok"),
            size: 2,
            mode: 0o644,
            chunks: vec![],
        };
        let mut head_entries = BTreeMap::new();
        head_entries.insert(
            "protected.txt".into(),
            Entry {
                path: "protected.txt".into(),
                revision: hash_bytes(b"r1").0,
                manifest: Some(manifest.clone()),
                origin: "alpha".into(),
                ..Default::default()
            },
        );
        head_entries.insert(
            "pending.txt".into(),
            Entry {
                path: "pending.txt".into(),
                revision: hash_bytes(b"r2").0,
                manifest: Some(manifest.clone()),
                origin: "alpha".into(),
                ..Default::default()
            },
        );
        head_entries.insert(
            "doc.conflict-beta-1234567890".into(),
            Entry {
                path: "doc.conflict-beta-1234567890".into(),
                revision: hash_bytes(b"r3").0,
                manifest: Some(manifest),
                origin: "beta".into(),
                conflict: true,
                ..Default::default()
            },
        );

        let head = Snapshot {
            sequence: 7,
            entries: head_entries.clone(),
        };
        let mut proj_entries = BTreeMap::new();
        proj_entries.insert("protected.txt".into(), head_entries["protected.txt"].clone());
        let proj = Snapshot {
            sequence: 7,
            entries: proj_entries,
        };

        let app = Router::new()
            .route("/v1/snapshot", get(move || async move { Json(head) }))
            .route("/v1/projection", get(move || async move { Json(proj) }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let status = fetch_live_status(&AppSettings {
            coordinator_url: format!("http://{}", addr),
            device_token: "t".repeat(32),
            ..Default::default()
        })
        .await;
        assert!(status.connected);
        assert_eq!(status.sequence, 7);
        assert_eq!(status.total_files, 3);
        assert_eq!(status.protected_files, 1);
        assert_eq!(
            status.pending_protection,
            vec!["doc.conflict-beta-1234567890", "pending.txt"]
        );
        assert_eq!(status.conflicts, vec!["doc.conflict-beta-1234567890"]);
        assert!(status.error.is_none());
    }
}
