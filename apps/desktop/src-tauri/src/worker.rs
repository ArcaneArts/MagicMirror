use crate::state::{DesktopState, StateStore, SyncGroup};
use anyhow::{bail, Result};
use mirror_core::agent::{materialize_repo_to_dir, random_id, Agent};
use mirror_core::coordinator::{Coordinator, SqliteCoordinatorOptions};
use mirror_core::discovery::run_beacon;
use mirror_core::gcs::{gcs_eligible_for_external_placement, GcsStore, DEFAULT_GCS_ENDPOINT};
use mirror_core::http_util::{detect_lan_ip, Client, Device};
use mirror_core::model::{
    CreateInviteRequest, CreateInviteResponse, CreateRepoRequest, Digest, MaterializeReport,
};
use mirror_core::s3::{s3_eligible_for_external_placement, S3Store};
use mirror_core::storage::MultiRetainedStore;
use mirror_core::store::{GcReport, LocalStore, RetainedStore};
use mirror_core::throttle::BandwidthLimiter;
use mirror_core::tls::{ensure_self_signed_identity, serve_axum_tls, server_acceptor};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};

struct RunningAgent {
    shutdown: watch::Sender<bool>,
    disconnected: Arc<AtomicBool>,
    limiter: BandwidthLimiter,
}

struct RunningCoordinator {
    coordinator: Arc<Coordinator>,
    shutdown: watch::Sender<bool>,
    advertise_url: String,
    port: u16,
    tls_enabled: bool,
}

pub struct WorkerManager {
    data_dir: PathBuf,
    coord: Mutex<Option<RunningCoordinator>>,
    agents: Mutex<HashMap<String, RunningAgent>>,
}

impl WorkerManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            coord: Mutex::new(None),
            agents: Mutex::new(HashMap::new()),
        }
    }

    pub async fn ensure_coordinator(&self, state: &DesktopState, advertise_url: String) -> Result<Arc<Coordinator>> {
        let mut guard = self.coord.lock().await;
        if let Some(running) = guard.as_ref() {
            if running.port == state.settings.coordinator_port
                && running.tls_enabled == state.settings.tls_enabled
            {
                return Ok(running.coordinator.clone());
            }
        }
        if let Some(old) = guard.take() {
            let _ = old.shutdown.send(true);
        }

        let mut backends: Vec<(String, Arc<dyn RetainedStore>)> = Vec::new();
        let mut independent = false;
        if !state.settings.s3_endpoint.is_empty() && !state.settings.s3_bucket.is_empty() {
            if let Ok(s3) = S3Store::open(
                &state.settings.s3_endpoint,
                &state.settings.s3_bucket,
                &state.settings.s3_access_key,
                &state.settings.s3_secret_key,
            ) {
                backends.push(("s3".into(), Arc::new(s3)));
                if state.settings.s3_external
                    && s3_eligible_for_external_placement(&state.settings.s3_endpoint)
                {
                    independent = true;
                }
            }
        }
        if !state.settings.gcs_bucket.is_empty() {
            let ep = if state.settings.gcs_endpoint.is_empty() {
                DEFAULT_GCS_ENDPOINT
            } else {
                &state.settings.gcs_endpoint
            };
            if let Ok(gcs) = GcsStore::open(ep, &state.settings.gcs_bucket, &state.settings.gcs_token)
            {
                backends.push(("gcs".into(), Arc::new(gcs)));
                if state.settings.gcs_external && gcs_eligible_for_external_placement(ep) {
                    independent = true;
                }
            }
        }
        let cloud: Option<Arc<dyn RetainedStore>> = match backends.len() {
            0 => None,
            1 => Some(backends.into_iter().next().unwrap().1),
            _ => Some(Arc::new(MultiRetainedStore::new(backends)?)),
        };

        let admin_device = Device {
            id: "local-admin".into(),
            secret: state.local_admin_secret.clone(),
            peer: String::new(),
            write: true,
            principal: std::env::var("USER").unwrap_or_else(|_| "owner".into()),
            device_name: "This Mac (Operator)".into(),
            host_id: state.host_id.clone(),
            role: "admin".into(),
            revoked: false,
            repos: vec![],
        };

        let tls_identity = if state.settings.tls_enabled {
            Some(ensure_self_signed_identity(&self.data_dir, &[])?)
        } else {
            None
        };
        let cert_fingerprint = tls_identity
            .as_ref()
            .map(|id| id.fingerprint.clone())
            .unwrap_or_default();

        let coord = Coordinator::open_sqlite_configured(SqliteCoordinatorOptions {
            db_path: self.data_dir.join("coordinator.sqlite"),
            staging_dir: self.data_dir.join("staging-chunks"),
            devices: vec![admin_device],
            peer_secret: state.local_peer_secret.clone(),
            cloud,
            cloud_external: independent,
            advertise_url: advertise_url.clone(),
            cert_fingerprint,
        })?;

        let bind_addr = if state.settings.allow_lan {
            format!("0.0.0.0:{}", state.settings.coordinator_port)
        } else {
            format!("127.0.0.1:{}", state.settings.coordinator_port)
        };
        let listener = TcpListener::bind(&bind_addr).await?;
        let (tx, mut rx) = watch::channel(false);
        let router = coord.clone().router();
        if let Some(identity) = tls_identity {
            let acceptor = server_acceptor(&identity)?;
            tokio::spawn(async move {
                if let Err(err) = serve_axum_tls(listener, router, acceptor, rx).await {
                    tracing::error!(error = %err, "embedded TLS coordinator stopped");
                }
            });
        } else {
            tokio::spawn(async move {
                let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                });
                if let Err(err) = server.await {
                    tracing::error!(error = %err, "embedded coordinator stopped");
                }
            });
        }
        if state.settings.allow_lan {
            let beacon_rx = tx.subscribe();
            let host_id = state.host_id.clone();
            let adv = advertise_url.clone();
            let repo_names: Vec<String> = state.groups.iter().map(|g| g.name.clone()).collect();
            tokio::spawn(async move {
                run_beacon(host_id, adv, move || repo_names.clone(), beacon_rx).await;
            });
        }

        tracing::info!(
            bind = %bind_addr,
            advertise = %advertise_url,
            tls = state.settings.tls_enabled,
            "embedded coordinator started"
        );
        *guard = Some(RunningCoordinator {
            coordinator: coord.clone(),
            shutdown: tx,
            advertise_url,
            port: state.settings.coordinator_port,
            tls_enabled: state.settings.tls_enabled,
        });
        Ok(coord)
    }

    pub async fn reconcile(&self, state: &DesktopState, advertise_url: String) -> Result<()> {
        if state.settings.embedded_coordinator_enabled {
            let _ = self.ensure_coordinator(state, advertise_url).await;
        }
        if state.paused {
            self.stop_all_agents().await;
            return Ok(());
        }

        let wanted: HashMap<String, SyncGroup> = state
            .groups
            .iter()
            .filter(|g| g.enabled && !g.root_path.is_empty() && g.mode != "on-demand")
            .map(|g| (g.id.clone(), g.clone()))
            .collect();

        // Stop agents for removed or disabled groups.
        {
            let mut agents = self.agents.lock().await;
            let to_stop: Vec<String> = agents
                .keys()
                .filter(|id| !wanted.contains_key(*id))
                .cloned()
                .collect();
            for id in to_stop {
                if let Some(running) = agents.remove(&id) {
                    let _ = running.shutdown.send(true);
                }
            }
        }

        // Start missing agents and update disconnected & bandwidth settings on running agents.
        let max_bps = state.settings.bandwidth_limit_kbps.saturating_mul(1024);
        for (id, group) in wanted {
            let existing = self
                .agents
                .lock()
                .await
                .get(&id)
                .map(|r| (r.disconnected.clone(), r.limiter.clone()));
            if let Some((flag, limiter)) = existing {
                flag.store(group.disconnected, Ordering::Relaxed);
                limiter.set_rate(max_bps);
                continue;
            }
            if let Err(err) = self.start_agent_for_group(state, &group).await {
                tracing::warn!(group = %group.id, error = %err, "could not start group agent");
            }
        }
        Ok(())
    }

    pub async fn run_chunk_gc(&self, state: &DesktopState) -> Result<GcReport> {
        let mut total = GcReport::default();
        let api = crate::state::local_coordinator_client(&state.settings, &state.local_admin_secret);
        let mut live_by_repo: HashMap<String, HashSet<Digest>> = HashMap::new();
        for g in &state.groups {
            if live_by_repo.contains_key(&g.repo_id) {
                continue;
            }
            let mut digests = HashSet::new();
            if let Ok(snap) = api.repo(&g.repo_id).snapshot().await {
                for entry in snap.entries.values() {
                    if let Some(m) = &entry.manifest {
                        for ch in &m.chunks {
                            digests.insert(ch.digest.clone());
                        }
                    }
                }
            }
            live_by_repo.insert(g.repo_id.clone(), digests);
        }
        let min_age = Duration::from_secs(60);
        for g in &state.groups {
            let store = LocalStore::new(self.data_dir.join("agents").join(&g.id).join("chunks"));
            let live = live_by_repo.get(&g.repo_id).cloned().unwrap_or_default();
            if let Ok(r) = store.gc(&live, min_age) {
                total.scanned += r.scanned;
                total.removed += r.removed;
                total.bytes_reclaimed += r.bytes_reclaimed;
                total.kept += r.kept;
            }
        }
        Ok(total)
    }

    pub async fn stop_group_agent(&self, group_id: &str) {
        if let Some(running) = self.agents.lock().await.remove(group_id) {
            running.disconnected.store(true, Ordering::Relaxed);
            let _ = running.shutdown.send(true);
        }
    }

    pub async fn materialize_group(
        &self,
        state: &DesktopState,
        group: &SyncGroup,
    ) -> Result<MaterializeReport> {
        let dest = expand_tilde(&group.root_path);
        if dest.as_os_str().is_empty() {
            bail!("mirror has no local destination folder");
        }
        // If destination is a symlink to CloudStorage, replace it with a real folder so files live locally.
        if let Ok(meta) = std::fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() {
                std::fs::remove_file(&dest)?;
                std::fs::create_dir_all(&dest)?;
            }
        }
        let (server_url, token) = if group.remote_server.is_empty() {
            (
                format!("http://127.0.0.1:{}", state.settings.coordinator_port),
                state.local_admin_secret.clone(),
            )
        } else {
            (group.remote_server.clone(), group.device_secret.clone())
        };
        let state_dir = self.data_dir.join("agents").join(&group.id);
        let store = LocalStore::new(state_dir.join("chunks"));
        let staging = state_dir.join("materialize-stage");
        materialize_repo_to_dir(
            &group.repo_id,
            &Client::new(&server_url, token),
            &store,
            &staging,
            &dest,
        )
        .await
    }

    pub fn remove_group_state_dir(&self, group_id: &str) {
        let state_dir = self.data_dir.join("agents").join(group_id);
        let _ = std::fs::remove_dir_all(state_dir);
    }

    async fn start_agent_for_group(&self, state: &DesktopState, group: &SyncGroup) -> Result<()> {
        let root_path = expand_tilde(&group.root_path);
        if !root_path.is_dir() {
            bail!("folder does not exist: {}", root_path.display());
        }
        let state_dir = self.data_dir.join("agents").join(&group.id);
        std::fs::create_dir_all(&state_dir)?;

        let bind_host = if state.settings.allow_lan {
            "0.0.0.0:0"
        } else {
            "127.0.0.1:0"
        };
        let peer_listener = TcpListener::bind(bind_host).await?;
        let peer_port = peer_listener.local_addr()?.port();
        let advertised_peer = if state.settings.allow_lan {
            match detect_lan_ip() {
                Some(ip) => format!("http://{}:{}", ip, peer_port),
                None => format!("http://127.0.0.1:{}", peer_port),
            }
        } else {
            format!("http://127.0.0.1:{}", peer_port)
        };

        let (server_url, dev_secret, peer_secret) = if group.remote_server.is_empty() {
            // Locally hosted repository on embedded coordinator.
            let coord = self
                .coord
                .lock()
                .await
                .as_ref()
                .map(|c| c.coordinator.clone())
                .ok_or_else(|| anyhow::anyhow!("embedded coordinator not running"))?;
            let dev_id = if group.device_id.is_empty() {
                format!("peer-{}", sanitize_id(&group.id))
            } else {
                group.device_id.clone()
            };
            let secret = if group.device_secret.len() >= 32 {
                group.device_secret.clone()
            } else {
                random_id()
            };
            coord
                .ensure_repo(CreateRepoRequest {
                    id: group.repo_id.clone(),
                    name: group.name.clone(),
                    min_independent_copies: group.min_independent_copies.max(1),
                })
                .await?;
            coord
                .upsert_device(Device {
                    id: dev_id,
                    secret: secret.clone(),
                    peer: advertised_peer,
                    write: true,
                    principal: std::env::var("USER").unwrap_or_else(|_| "owner".into()),
                    device_name: format!("{} (Seeder)", group.name),
                    host_id: state.host_id.clone(),
                    role: "write".into(),
                    revoked: false,
                    repos: vec![group.repo_id.clone()],
                })
                .await?;
            (
                format!("http://127.0.0.1:{}", state.settings.coordinator_port),
                secret,
                state.local_peer_secret.clone(),
            )
        } else {
            (
                group.remote_server.clone(),
                group.device_secret.clone(),
                group.peer_secret.clone(),
            )
        };

        let mut agent = Agent::open_for_repo(
            &group.repo_id,
            &root_path,
            &state_dir,
            peer_secret,
            if group.remote_server.is_empty() && state.settings.tls_enabled {
                crate::state::local_coordinator_client(&state.settings, &dev_secret)
                    .raw()
                    .clone()
            } else {
                Client::new(&server_url, dev_secret)
            },
            Duration::from_secs(state.settings.quiet_settle_seconds.max(1) as u64),
            state.settings.quiesced_git_enabled,
        )?;
        agent.set_disconnected(group.disconnected);
        agent.set_bandwidth_limit(state.settings.bandwidth_limit_kbps.saturating_mul(1024));
        let disconnected_flag = agent.disconnected_flag();
        let limiter = agent.bandwidth_limiter();
        let peer_router = agent.peer_router();
        let (tx, rx) = watch::channel(false);
        let mut http_rx = rx.clone();
        tokio::spawn(async move {
            let _ = axum::serve(peer_listener, peer_router)
                .with_graceful_shutdown(async move {
                    let _ = http_rx.changed().await;
                })
                .await;
        });
        tokio::spawn(async move {
            if let Err(err) = agent.run(rx, Duration::from_millis(400)).await {
                tracing::error!(error = %err, "agent loop exited");
            }
        });

        self.agents.lock().await.insert(
            group.id.clone(),
            RunningAgent {
                shutdown: tx,
                disconnected: disconnected_flag,
                limiter,
            },
        );
        tracing::info!(group = %group.id, repo = %group.repo_id, "started embedded sync agent");
        Ok(())
    }

    pub async fn stop_all_agents(&self) {
        let mut agents = self.agents.lock().await;
        for (_, running) in agents.drain() {
            let _ = running.shutdown.send(true);
        }
    }

    pub async fn active_worker_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.agents.lock().await.keys().cloned().collect();
        ids.sort();
        ids
    }

    pub async fn is_coordinator_running(&self) -> bool {
        self.coord.lock().await.is_some()
    }

    pub async fn coordinator_advertise_url(&self) -> Option<String> {
        self.coord
            .lock()
            .await
            .as_ref()
            .map(|c| c.advertise_url.clone())
    }

    pub async fn create_invite(
        &self,
        state: &DesktopState,
        advertise_url: String,
        repo_id: &str,
        role: &str,
    ) -> Result<CreateInviteResponse> {
        let coord = self.ensure_coordinator(state, advertise_url.clone()).await?;
        coord
            .create_invite(
                repo_id,
                CreateInviteRequest {
                    role: role.to_string(),
                    ttl_seconds: 7 * 86400,
                    max_uses: 25,
                    advertise_server: advertise_url,
                },
            )
            .await
    }
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

pub fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    let truncated: String = trimmed.chars().take(24).collect();
    if truncated.is_empty() {
        "repo".to_string()
    } else {
        truncated
    }
}

enum MacosFpHost {
    /// Unified single-app bundle with embedded Swift CLI helper (`Contents/MacOS/mirror-fp-helper`).
    UnifiedHelper(PathBuf),
    /// Standalone Swift `Magic Mirror.app` (`Contents/MacOS/Magic Mirror`).
    LegacyApp(PathBuf),
}

/// Register a macOS File Provider domain via the unified bundle's `mirror-fp-helper`
/// or the standalone signed Swift `Magic Mirror.app` if installed.
/// Returns `(domain_uuid, mounted_cloud_storage_path)`.
pub fn register_macos_finder_domain(
    server: &str,
    token: &str,
    repo_id: &str,
    label: &str,
    writable: bool,
) -> Result<(String, String)> {
    let host = find_macos_fp_host()?;
    let domain_uuid = uuid_v4_like();
    let cfg = serde_json::json!({
        "server": server,
        "token": token,
        "repoId": repo_id,
        "writable": writable,
    });
    let cfg_path = StateStore::default_dir().join(format!("fp-register-{}.json", domain_uuid));
    if let Some(parent) = cfg_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&cfg_path, serde_json::to_vec(&cfg)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&cfg_path, std::fs::Permissions::from_mode(0o600));
    }

    let (output, root_out) = match host {
        MacosFpHost::UnifiedHelper(helper) => {
            let output = std::process::Command::new(&helper)
                .args([
                    "--qa",
                    "register",
                    &domain_uuid,
                    &cfg_path.to_string_lossy(),
                    label,
                ])
                .output()?;
            let _ = std::fs::remove_file(&cfg_path);
            let root = if output.status.success() {
                std::process::Command::new(&helper)
                    .args(["--qa", "root", &domain_uuid])
                    .output()
                    .ok()
            } else {
                None
            };
            (output, root)
        }
        MacosFpHost::LegacyApp(app) => {
            let output = std::process::Command::new("open")
                .args([
                    "-g",
                    "-j",
                    "-n",
                    "-W",
                    "-a",
                    &app.to_string_lossy(),
                    "--args",
                    "--qa",
                    "register",
                    &domain_uuid,
                    &cfg_path.to_string_lossy(),
                    label,
                ])
                .output()?;
            let _ = std::fs::remove_file(&cfg_path);
            let root = if output.status.success() {
                std::process::Command::new(app.join("Contents/MacOS/Magic Mirror"))
                    .args(["--qa", "root", &domain_uuid])
                    .output()
                    .ok()
            } else {
                None
            };
            (output, root)
        }
    };

    if !output.status.success() {
        bail!(
            "File Provider registration failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let mount_path = root_out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Ok((domain_uuid, mount_path))
}

pub fn unregister_macos_finder_domain(domain_uuid: &str) {
    if domain_uuid.is_empty() {
        return;
    }
    if let Ok(host) = find_macos_fp_host() {
        let bin = match host {
            MacosFpHost::UnifiedHelper(helper) => helper,
            MacosFpHost::LegacyApp(app) => app.join("Contents/MacOS/Magic Mirror"),
        };
        let _ = std::process::Command::new(bin)
            .args(["--qa", "remove", domain_uuid])
            .output();
    }
}

fn find_macos_fp_host() -> Result<MacosFpHost> {
    let mut bundle_candidates: Vec<PathBuf> = Vec::new();
    if let Some(cur) = crate::macos_setup::current_app_bundle() {
        bundle_candidates.push(cur);
    }
    if let Some(home) = dirs::home_dir() {
        bundle_candidates.push(home.join("Applications/Magic Mirror.app"));
    }
    bundle_candidates.push(PathBuf::from("/Applications/Magic Mirror.app"));

    for app in &bundle_candidates {
        let helper = app.join("Contents/MacOS/mirror-fp-helper");
        if helper.is_file() {
            return Ok(MacosFpHost::UnifiedHelper(helper));
        }
    }
    for app in &bundle_candidates {
        if app.join("Contents/MacOS/Magic Mirror").is_file() {
            return Ok(MacosFpHost::LegacyApp(app.clone()));
        }
    }
    Err(anyhow::anyhow!(
        "Signed Magic Mirror.app File Provider host not found in ~/Applications or /Applications."
    ))
}

pub fn link_empty_dir_to_mount(folder: &str, mount_path: &str) {
    if folder.is_empty() || mount_path.is_empty() {
        return;
    }
    let dir = expand_tilde(folder);
    let is_empty = std::fs::read_dir(&dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false);
    if is_empty && std::fs::remove_dir(&dir).is_ok() {
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(mount_path, &dir);
        }
    }
}

pub fn safe_delete_local_folder(raw_path: &str) -> Result<()> {
    let path = expand_tilde(raw_path);
    if path.as_os_str().is_empty() || path == std::path::Path::new("/") {
        bail!("refusing to delete root path");
    }
    if let Some(home) = dirs::home_dir() {
        if path == home {
            bail!("refusing to delete home directory");
        }
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            std::fs::remove_file(&path)?;
        }
        Ok(meta) if meta.is_dir() => {
            std::fs::remove_dir_all(&path)?;
        }
        Ok(_) => {
            std::fs::remove_file(&path)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn uuid_v4_like() -> String {
    let hex = random_id();
    format!(
        "{}-{}-4{}-a{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
    .to_uppercase()
}
