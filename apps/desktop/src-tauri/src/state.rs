use anyhow::Result;
use mirror_core::agent::random_id;
use mirror_core::api::CoordinatorClient;
use mirror_core::coordinator::DEFAULT_REPO_ID;
use mirror_core::http_util::{detect_lan_ip, local_host_id, valid_endpoint_url};
use mirror_core::model::ActivityEvent;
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
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub last_seen: i64,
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
    #[serde(default = "default_repo_id")]
    pub repo_id: String,
    #[serde(default)]
    pub remote_server: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_secret: String,
    #[serde(default)]
    pub peer_secret: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub finder_domain_id: String,
    #[serde(default)]
    pub finder_mount_path: String,
    #[serde(default)]
    pub disconnected: bool,
}

fn default_repo_id() -> String {
    DEFAULT_REPO_ID.to_string()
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
    #[serde(default = "default_true")]
    pub embedded_coordinator_enabled: bool,
    #[serde(default = "default_coord_port")]
    pub coordinator_port: u16,
    #[serde(default = "default_true")]
    pub allow_lan: bool,
    #[serde(default)]
    pub advertise_url: String,
    #[serde(default)]
    pub s3_endpoint: String,
    #[serde(default)]
    pub s3_bucket: String,
    #[serde(default)]
    pub s3_access_key: String,
    #[serde(default)]
    pub s3_secret_key: String,
    #[serde(default)]
    pub s3_external: bool,
    #[serde(default)]
    pub gcs_bucket: String,
    #[serde(default)]
    pub gcs_endpoint: String,
    #[serde(default)]
    pub gcs_token: String,
    #[serde(default)]
    pub gcs_external: bool,
    #[serde(default)]
    pub bandwidth_limit_kbps: u64,
    #[serde(default)]
    pub tls_enabled: bool,
}

fn default_true() -> bool {
    true
}
fn default_coord_port() -> u16 {
    8100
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
            embedded_coordinator_enabled: true,
            coordinator_port: 8100,
            allow_lan: true,
            advertise_url: String::new(),
            s3_endpoint: String::new(),
            s3_bucket: String::new(),
            s3_access_key: String::new(),
            s3_secret_key: String::new(),
            s3_external: false,
            gcs_bucket: String::new(),
            gcs_endpoint: String::new(),
            gcs_token: String::new(),
            gcs_external: false,
            bandwidth_limit_kbps: 0,
            tls_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopState {
    pub paused: bool,
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub local_peer_secret: String,
    #[serde(default)]
    pub local_admin_secret: String,
    pub memberships: Vec<Membership>,
    pub groups: Vec<SyncGroup>,
    pub settings: AppSettings,
}

impl Default for DesktopState {
    fn default() -> Self {
        let host_id = local_host_id();
        Self {
            paused: false,
            host_id: host_id.clone(),
            local_peer_secret: random_id(),
            local_admin_secret: random_id(),
            memberships: vec![Membership {
                id: "local-admin".into(),
                principal: whoami_name(),
                device_name: "This Mac (Operator)".into(),
                role: "admin".into(),
                peer_url: String::new(),
                status: "active".into(),
                host_id,
                last_seen: 0,
            }],
            groups: Vec::new(),
            settings: AppSettings::default(),
        }
    }
}

fn whoami_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "owner".into())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveCoordinatorStatus {
    pub connected: bool,
    pub embedded_running: bool,
    pub advertise_url: String,
    pub active_workers: Vec<String>,
    pub sequence: u64,
    pub total_files: usize,
    pub protected_files: usize,
    pub pending_protection: Vec<String>,
    pub conflicts: Vec<String>,
    pub active_peers: usize,
    pub bytes_served: u64,
    pub recent_events: Vec<ActivityEvent>,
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
        let mut state: DesktopState = if path.exists() {
            let raw = fs::read(&path)?;
            serde_json::from_slice(&raw).unwrap_or_default()
        } else {
            DesktopState::default()
        };
        if state.host_id.is_empty() {
            state.host_id = local_host_id();
        }
        if state.local_peer_secret.len() < 32 {
            state.local_peer_secret = random_id();
        }
        if state.local_admin_secret.len() < 32 {
            state.local_admin_secret = random_id();
        }
        let mut store = Self { path, state };
        store.enforce_safety_floors();
        Ok(store)
    }

    pub fn default_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("MagicMirror")
    }

    pub fn default_path() -> PathBuf {
        Self::default_dir().join("desktop-state.json")
    }

    pub fn state(&self) -> DesktopState {
        self.state.clone()
    }

    pub fn effective_advertise_url(&self) -> String {
        if !self.state.settings.advertise_url.trim().is_empty() {
            return self
                .state
                .settings
                .advertise_url
                .trim()
                .trim_end_matches('/')
                .to_string();
        }
        let scheme = if self.state.settings.tls_enabled {
            "https"
        } else {
            "http"
        };
        let port = self.state.settings.coordinator_port;
        if self.state.settings.allow_lan {
            if let Some(ip) = detect_lan_ip() {
                return format!("{}://{}:{}", scheme, ip, port);
            }
        }
        format!("{}://127.0.0.1:{}", scheme, port)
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
        if group.repo_id.is_empty() {
            group.repo_id = DEFAULT_REPO_ID.to_string();
        }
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

    pub fn set_group_disconnected(&mut self, id: &str, disconnected: bool) -> Result<DesktopState> {
        if let Some(group) = self.state.groups.iter_mut().find(|g| g.id == id) {
            group.disconnected = disconnected;
        }
        self.persist()?;
        Ok(self.state.clone())
    }

    pub fn find_group_by_path(&self, raw_path: &str) -> Option<SyncGroup> {
        let needle = normalize_path_str(raw_path);
        self.state.groups.iter().find(|g| {
            let root = normalize_path_str(&g.root_path);
            let mount = normalize_path_str(&g.finder_mount_path);
            (!root.is_empty() && root == needle) || (!mount.is_empty() && mount == needle)
        }).cloned()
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
        if self.state.settings.coordinator_port == 0 {
            self.state.settings.coordinator_port = 8100;
        }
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayBridgeMirror {
    pub id: String,
    pub name: String,
    pub path: String,
    pub finder_mount_path: String,
    pub mode: String,
    pub disconnected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayBridgeConfig {
    pub ipc_url: String,
    pub ipc_token: String,
    pub mirrors: Vec<TrayBridgeMirror>,
}

pub fn normalize_path_str(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        dirs::home_dir()
            .map(|h| h.join(rest).to_string_lossy().to_string())
            .unwrap_or_else(|| trimmed.to_string())
    } else {
        trimmed.to_string()
    };
    fs::canonicalize(&expanded)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or(expanded)
}

/// Publish `tray-bridge.json` to both Application Support and any macOS App Group containers
/// matching `*.art.arcane.magicmirror` so Finder Sync can read mirror states and dispatch actions.
/// When running an unsigned dev binary (`pnpm tauri dev`), macOS TCC denies direct writes to
/// `~/Library/Group Containers/*`; in that case we pipe the JSON via stdin to the signed
/// `mirror-fp-helper write-bridge -` helper inside `Magic Mirror.app`.
pub fn write_tray_bridge(ipc_url: &str, ipc_token: &str, state: &DesktopState) {
    let payload = TrayBridgeConfig {
        ipc_url: ipc_url.to_string(),
        ipc_token: ipc_token.to_string(),
        mirrors: state
            .groups
            .iter()
            .map(|g| TrayBridgeMirror {
                id: g.id.clone(),
                name: g.name.clone(),
                path: normalize_path_str(&g.root_path),
                finder_mount_path: normalize_path_str(&g.finder_mount_path),
                mode: g.mode.clone(),
                disconnected: g.disconnected,
            })
            .collect(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&payload) else {
        return;
    };

    // Always write to Application Support.
    let support_path = StateStore::default_dir().join("tray-bridge.json");
    let _ = write_private_atomic(&support_path, &bytes);

    // Attempt direct writes to any macOS App Group container (succeeds when signed with App Group entitlement).
    let mut group_written = false;
    if let Some(home) = dirs::home_dir() {
        let group_root = home.join("Library/Group Containers");
        if let Ok(entries) = fs::read_dir(&group_root) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if name.ends_with(".art.arcane.magicmirror") {
                        let target = entry.path().join("tray-bridge.json");
                        if write_private_atomic(&target, &bytes).is_ok() {
                            group_written = true;
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    if !group_written && !write_tray_bridge_via_helper(&bytes) {
        tracing::warn!(
            "could not publish tray-bridge.json to macOS App Group container; Finder right-click actions require Magic Mirror.app in ~/Applications"
        );
    }
    #[cfg(not(target_os = "macos"))]
    let _ = group_written;
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path)
}

#[cfg(target_os = "macos")]
fn write_tray_bridge_via_helper(bytes: &[u8]) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut candidates = Vec::new();
    if let Some(cur) = crate::macos_setup::current_app_bundle() {
        candidates.push(cur.join("Contents/MacOS/mirror-fp-helper"));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join("Applications/Magic Mirror.app/Contents/MacOS/mirror-fp-helper"));
    }
    candidates.push(PathBuf::from(
        "/Applications/Magic Mirror.app/Contents/MacOS/mirror-fp-helper",
    ));

    let Some(helper) = candidates.into_iter().find(|p| p.is_file()) else {
        return false;
    };
    let Ok(mut child) = Command::new(&helper)
        .args(["write-bridge", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(bytes).is_err() {
            let _ = child.kill();
            return false;
        }
    }
    match child.wait_with_output() {
        Ok(out) if out.status.success() => true,
        Ok(out) => {
            tracing::warn!(
                stderr = %String::from_utf8_lossy(&out.stderr).trim(),
                "mirror-fp-helper write-bridge failed"
            );
            false
        }
        Err(_) => false,
    }
}

pub fn local_coordinator_client(settings: &AppSettings, token: &str) -> CoordinatorClient {
    if settings.tls_enabled {
        let url = format!("https://127.0.0.1:{}", settings.coordinator_port);
        if let Ok(id) = mirror_core::tls::ensure_self_signed_identity(&StateStore::default_dir(), &[]) {
            if let Ok(client) = CoordinatorClient::new_pinned(&url, token, &id.fingerprint) {
                return client;
            }
        }
    }
    CoordinatorClient::new(format!("http://127.0.0.1:{}", settings.coordinator_port), token)
}

pub async fn fetch_live_status(
    settings: &AppSettings,
    fallback_token: &str,
    embedded_running: bool,
    advertise_url: String,
    active_workers: Vec<String>,
    groups: &[SyncGroup],
) -> LiveCoordinatorStatus {
    let token = if settings.device_token.len() >= 32 {
        settings.device_token.as_str()
    } else if embedded_running && fallback_token.len() >= 32 {
        fallback_token
    } else {
        return LiveCoordinatorStatus {
            embedded_running,
            advertise_url,
            active_workers,
            error: Some(
                "Configure a 32+ character device token in Settings or enable the embedded coordinator."
                    .into(),
            ),
            ..Default::default()
        };
    };
    let api = if embedded_running && settings.device_token.len() < 32 {
        local_coordinator_client(settings, token)
    } else {
        let coord_url = settings.coordinator_url.clone();
        if !valid_endpoint_url(&coord_url) {
            return LiveCoordinatorStatus {
                embedded_running,
                advertise_url,
                active_workers,
                error: Some("Coordinator URL must be a valid HTTP or HTTPS endpoint.".into()),
                ..Default::default()
            };
        }
        CoordinatorClient::new(&coord_url, token)
    };
    let mut repo_ids: Vec<String> = groups
        .iter()
        .filter(|g| g.remote_server.is_empty() && !g.repo_id.is_empty())
        .map(|g| g.repo_id.clone())
        .collect();
    if repo_ids.is_empty() {
        repo_ids.push(DEFAULT_REPO_ID.to_string());
    }
    repo_ids.sort();
    repo_ids.dedup();

    let mut total_files = 0usize;
    let mut protected_files = 0usize;
    let mut max_seq = 0u64;
    let mut pending_protection = Vec::new();
    let mut conflicts = Vec::new();
    let mut active_peers = 0usize;
    let mut bytes_served = 0u64;
    let mut recent_events = Vec::new();
    let mut any_connected = false;
    let mut any_projection = false;
    let mut last_err = None;

    for repo_id in repo_ids {
        let repo_api = api.repo(&repo_id);
        let head = match repo_api.snapshot().await {
            Ok(s) => {
                any_connected = true;
                s
            }
            Err(err) => {
                last_err = Some(format!("Coordinator unreachable: {}", err));
                continue;
            }
        };
        max_seq = max_seq.max(head.sequence);
        let projection = repo_api.projection().await.ok();
        if projection.is_some() {
            any_projection = true;
        }
        if let Ok(act) = repo_api.activity().await {
            active_peers = active_peers.max(act.active_peers);
            bytes_served = bytes_served.max(act.bytes_served);
            recent_events.extend(act.recent);
        }

        for (path, entry) in &head.entries {
            if entry.manifest.is_none() {
                continue;
            }
            total_files += 1;
            let display = if repo_id == DEFAULT_REPO_ID {
                path.clone()
            } else {
                format!("{}:{}", repo_id, path)
            };
            if entry.conflict {
                conflicts.push(display.clone());
            }
            let is_projected = projection
                .as_ref()
                .and_then(|p| p.entries.get(path))
                .map(|p| p.revision == entry.revision)
                .unwrap_or(false);
            if is_projected {
                protected_files += 1;
            } else if projection.is_some() {
                pending_protection.push(display);
            }
        }
    }

    pending_protection.sort();
    conflicts.sort();
    recent_events.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    recent_events.truncate(20);

    LiveCoordinatorStatus {
        connected: any_connected,
        embedded_running,
        advertise_url,
        active_workers,
        sequence: max_seq,
        total_files,
        protected_files,
        pending_protection,
        conflicts,
        active_peers,
        bytes_served,
        recent_events,
        projection_available: any_projection,
        error: if any_connected {
            if any_projection {
                None
            } else {
                Some("Connected — waiting for a second peer or cloud backend before Finder offload.".into())
            }
        } else {
            last_err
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
                repo_id: "test-repo".into(),
                remote_server: String::new(),
                device_id: String::new(),
                device_secret: String::new(),
                peer_secret: String::new(),
                role: "admin".into(),
                finder_domain_id: String::new(),
                finder_mount_path: String::new(),
                disconnected: false,
            })
            .unwrap();
        let grp = state.groups.iter().find(|g| g.id == "grp-zero").unwrap();
        assert_eq!(grp.min_independent_copies, 1, "must enforce offload floor >= 1");

        store.set_group_disconnected("grp-zero", true).unwrap();
        assert!(store.find_group_by_path("/tmp/test").unwrap().disconnected);

        store
            .upsert_membership(Membership {
                id: "laptop".into(),
                principal: "cyberpwn".into(),
                device_name: "MacBook Air".into(),
                role: "write".into(),
                peer_url: "http://127.0.0.1:8105".into(),
                status: "active".into(),
                host_id: "host-air".into(),
                last_seen: 0,
            })
            .unwrap();
        store.set_paused(true).unwrap();

        let reloaded = StateStore::open(&path).unwrap();
        assert!(reloaded.state().paused);
        assert!(reloaded.state().memberships.iter().any(|m| m.id == "laptop"));
        assert!(reloaded.state().groups.iter().any(|g| g.id == "grp-zero"));
    }

    #[tokio::test]
    async fn test_fetch_live_status_requires_token_and_valid_url() {
        let missing =
            fetch_live_status(&AppSettings::default(), "", false, String::new(), vec![], &[]).await;
        assert!(!missing.connected);
        assert!(missing.error.is_some());

        let bad_url = fetch_live_status(
            &AppSettings {
                coordinator_url: "ftp://invalid".into(),
                device_token: "a".repeat(32),
                ..Default::default()
            },
            "",
            false,
            String::new(),
            vec![],
            &[],
        )
        .await;
        assert!(!bad_url.connected);
        assert!(bad_url.error.unwrap().contains("HTTP"));
    }

    #[tokio::test]
    async fn test_fetch_live_status_parses_snapshot_projection_and_conflicts() {
        use axum::{routing::get, Json, Router};
        use mirror_core::model::{hash_bytes, Entry, Manifest, Snapshot};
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

        let status = fetch_live_status(
            &AppSettings {
                coordinator_url: format!("http://{}", addr),
                device_token: "t".repeat(32),
                ..Default::default()
            },
            "",
            false,
            String::new(),
            vec![],
            &[],
        )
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
