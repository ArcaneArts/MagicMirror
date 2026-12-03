use crate::apply::{
    flock_exclusive_nonblocking, fstat_fd, is_dir, is_regular, link_at, link_path_to_at,
    lstat_in_root, open_dir_at, open_dir_root, open_regular_at, open_regular_in_root,
    prune_empty_dirs, rename_at, same_inode, same_stat, split_parent, stat_path,
};
use crate::coordinator::{Receipt, DEFAULT_REPO_ID};
use crate::http_util::{authorized, shared_http_client, valid_endpoint_url, verify_chunk_bytes, Client};
use crate::ignore::IgnoreRules;
use crate::model::{
    valid_path, valid_repo_id, verify_chunk_grant, AnnounceRequest, Change, ChunkSourcesResponse,
    Digest, Entry, Manifest, MaterializeReport, Proposal, Snapshot,
};
use crate::store::{create_staging_file, sync_directory, GcReport, LocalStore};
use crate::throttle::BandwidthLimiter;
use anyhow::{bail, Result};
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rand::RngCore;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;
use walkdir::WalkDir;

#[derive(Debug)]
struct ChangedError;

impl std::fmt::Display for ChangedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("file changed during capture")
    }
}
impl std::error::Error for ChangedError {}

#[derive(Debug)]
pub struct PersistenceError(pub anyhow::Error);

impl std::fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "persistence error: {}", self.0)
    }
}
impl std::error::Error for PersistenceError {}

#[derive(Clone, Copy)]
struct Observation {
    stat: Option<libc::stat>,
    since: Instant,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Journal {
    #[serde(default)]
    pub applied: BTreeMap<String, Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox: Option<Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<ApplyIntent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ApplyIntent {
    pub incoming: Entry,
    pub prior: Entry,
    pub recovery: String,
}

pub struct Agent {
    pub repo_id: String,
    pub root_path: PathBuf,
    pub state_path: PathBuf,
    pub peer_secret: String,
    pub server: Client,
    pub store: LocalStore,
    pub quiet: Duration,
    pub quiesced: bool,
    disconnected: Arc<AtomicBool>,
    limiter: BandwidthLimiter,
    root_dir: File,
    root_stat: libc::stat,
    db: std::sync::Mutex<Connection>,
    _lock: File,
    pub(crate) journal: Journal,
    observed: HashMap<String, Observation>,
}

#[derive(Clone)]
pub struct PeerServerState {
    pub peer_secret: String,
    pub store: LocalStore,
    pub disconnected: Arc<AtomicBool>,
    pub limiter: BandwidthLimiter,
}

impl Agent {
    pub fn open(
        root_path: impl AsRef<Path>,
        state_path: impl AsRef<Path>,
        peer_secret: String,
        server: Client,
        quiet: Duration,
        quiesced: bool,
    ) -> Result<Self> {
        Self::open_for_repo(
            DEFAULT_REPO_ID,
            root_path,
            state_path,
            peer_secret,
            server,
            quiet,
            quiesced,
        )
    }

    pub fn open_for_repo(
        repo_id: impl Into<String>,
        root_path: impl AsRef<Path>,
        state_path: impl AsRef<Path>,
        peer_secret: String,
        server: Client,
        quiet: Duration,
        quiesced: bool,
    ) -> Result<Self> {
        let repo_id = repo_id.into();
        if !valid_repo_id(&repo_id) {
            bail!("invalid repository ID {:?}", repo_id);
        }
        if !valid_endpoint_url(&server.url)
            || server.secret.len() < 32
            || peer_secret.len() < 32
            || server.secret == peer_secret
        {
            bail!("agent requires a valid coordinator URL and distinct secrets of at least 32 characters");
        }
        if quiet.is_zero() {
            bail!("settle duration must be positive");
        }
        let root_path = fs::canonicalize(root_path)?;
        fs::create_dir_all(state_path.as_ref())?;
        let _ = fs::set_permissions(state_path.as_ref(), fs::Permissions::from_mode(0o700));
        let state_path = fs::canonicalize(state_path)?;
        if within(&root_path, &state_path)
            || within(&state_path, &root_path)
            || state_path == root_path
        {
            bail!("sync root and state directory must not overlap");
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(state_path.join("agent.lock"))?;
        let _ = fs::set_permissions(state_path.join("agent.lock"), fs::Permissions::from_mode(0o600));
        flock_exclusive_nonblocking(&lock_file)
            .map_err(|e| anyhow::anyhow!("agent state is locked: {}", e))?;

        let root_dir = open_dir_root(&root_path)?;
        let root_stat = fstat_fd(root_dir.as_raw_fd())?;
        let db = Connection::open(state_path.join("journal.sqlite"))?;

        let store = LocalStore::new(state_path.join("chunks"));
        let mut agent = Self {
            repo_id,
            root_path,
            state_path,
            peer_secret,
            server,
            store,
            quiet,
            quiesced,
            disconnected: Arc::new(AtomicBool::new(false)),
            limiter: BandwidthLimiter::unlimited(),
            root_dir,
            root_stat,
            db: std::sync::Mutex::new(db),
            _lock: lock_file,
            journal: Journal::default(),
            observed: HashMap::new(),
        };
        agent.load()?;
        Ok(agent)
    }

    pub fn disconnected_flag(&self) -> Arc<AtomicBool> {
        self.disconnected.clone()
    }

    pub fn set_disconnected(&self, value: bool) {
        self.disconnected.store(value, Ordering::Relaxed);
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Relaxed)
    }

    pub fn set_bandwidth_limit(&self, bytes_per_sec: u64) {
        self.limiter.set_rate(bytes_per_sec);
    }

    pub fn bandwidth_limiter(&self) -> BandwidthLimiter {
        self.limiter.clone()
    }

    /// Reclaim unreferenced local chunks older than `min_age` while preserving every chunk
    /// referenced by applied files, queued outbox changes, or an in-flight apply intent.
    pub fn gc_unreferenced_chunks(&self, min_age: Duration) -> Result<GcReport> {
        let mut live = HashSet::new();
        for entry in self.journal.applied.values() {
            if let Some(m) = &entry.manifest {
                for ch in &m.chunks {
                    live.insert(ch.digest.clone());
                }
            }
        }
        if let Some(outbox) = &self.journal.outbox {
            for change in &outbox.changes {
                if let Some(m) = &change.manifest {
                    for ch in &m.chunks {
                        live.insert(ch.digest.clone());
                    }
                }
            }
        }
        if let Some(intent) = &self.journal.intent {
            for entry in [&intent.incoming, &intent.prior] {
                if let Some(m) = &entry.manifest {
                    for ch in &m.chunks {
                        live.insert(ch.digest.clone());
                    }
                }
            }
        }
        self.store.gc(&live, min_age)
    }

    fn route(&self, suffix: &str) -> String {
        if self.repo_id == DEFAULT_REPO_ID {
            format!("/v1/{}", suffix)
        } else {
            format!("/v1/repos/{}/{}", self.repo_id, suffix)
        }
    }

    fn load(&mut self) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS journal (id INTEGER PRIMARY KEY CHECK (id=1), root TEXT NOT NULL, state BLOB NOT NULL);",
        )?;
        let root_str = self.root_path.to_string_lossy().to_string();
        db.execute(
            "INSERT INTO journal VALUES (1, ?1, ?2) ON CONFLICT DO NOTHING",
            rusqlite::params![root_str, r#"{"applied":{}}"#.as_bytes()],
        )?;
        let (stored_root, data): (String, Vec<u8>) = db.query_row(
            "SELECT root, state FROM journal WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        drop(db);
        if stored_root != root_str {
            bail!("agent state already belongs to another root");
        }
        self.journal = serde_json::from_slice(&data)?;
        Ok(())
    }

    pub(crate) fn save(&self) -> Result<()> {
        let data = serde_json::to_vec(&self.journal)?;
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE journal SET state=?1 WHERE id=1", rusqlite::params![data])?;
        Ok(())
    }

    fn checkpoint(&self) -> Result<()> {
        self.save().map_err(|e| PersistenceError(e).into())
    }

    pub fn peer_router(&self) -> Router {
        let state = Arc::new(PeerServerState {
            peer_secret: self.peer_secret.clone(),
            store: self.store.clone(),
            disconnected: self.disconnected.clone(),
            limiter: self.limiter.clone(),
        });
        Router::new()
            .route("/v1/chunks/{digest}", get(handle_peer_chunk))
            .with_state(state)
    }

    /// Scan and index settled local changes into CAS and SQLite outbox without any network I/O.
    pub fn index_local_only(&mut self) -> Result<usize> {
        let current_root = stat_path(&self.root_path);
        match current_root {
            Ok(st) if same_inode(&st, &self.root_stat) => {}
            _ => bail!("sync root is missing or was replaced; no changes indexed"),
        }
        let fresh = self.scan(Instant::now())?;
        if fresh.is_empty() {
            return Ok(self
                .journal
                .outbox
                .as_ref()
                .map(|p| p.changes.len())
                .unwrap_or(0));
        }
        let mut merged: BTreeMap<String, Change> = BTreeMap::new();
        if let Some(existing) = &self.journal.outbox {
            for ch in &existing.changes {
                merged.insert(ch.path.clone(), ch.clone());
            }
        }
        for mut ch in fresh {
            if let Some(prev) = merged.get(&ch.path) {
                ch.base = prev.base.clone();
            }
            merged.insert(ch.path.clone(), ch);
        }
        let changes: Vec<Change> = merged.into_values().collect();
        let count = changes.len();
        self.journal.outbox = Some(Proposal {
            id: random_id(),
            changes,
        });
        self.checkpoint()?;
        Ok(count)
    }

    pub async fn run(
        &mut self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
        interval: Duration,
    ) -> Result<()> {
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::channel::<()>(32);

        // OS-native filesystem watcher (FSEvents on macOS, inotify on Linux).
        let fs_tx = wake_tx.clone();
        let _watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.is_ok() {
                let _ = fs_tx.try_send(());
            }
        })
        .ok()
        .and_then(|mut w| {
            use notify::Watcher;
            w.watch(&self.root_path, notify::RecursiveMode::Recursive)
                .ok()
                .map(|()| w)
        });

        // Background SSE listener waking this agent immediately when peers commit.
        let sse_url = format!("{}{}", self.server.url, self.route("events"));
        let sse_secret = self.server.secret.clone();
        let sse_tx = wake_tx.clone();
        let sse_disconnected = self.disconnected.clone();
        let mut sse_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(3))
                .build()
                .unwrap_or_else(|_| crate::http_util::shared_http_client());
            loop {
                if *sse_shutdown.borrow() {
                    break;
                }
                if sse_disconnected.load(Ordering::Relaxed) {
                    tokio::select! {
                        _ = sse_shutdown.changed() => break,
                        _ = tokio::time::sleep(Duration::from_secs(1)) => continue,
                    }
                }
                let req = client
                    .get(&sse_url)
                    .header("Authorization", format!("Bearer {}", sse_secret))
                    .header("Accept", "text/event-stream")
                    .send();
                let resp = tokio::select! {
                    _ = sse_shutdown.changed() => break,
                    r = req => r,
                };
                if let Ok(mut resp) = resp {
                    if resp.status().is_success() {
                        loop {
                            let chunk = tokio::select! {
                                _ = sse_shutdown.changed() => return,
                                c = resp.chunk() => c,
                            };
                            match chunk {
                                Ok(Some(bytes)) => {
                                    if bytes.windows(5).any(|w| w == b"data:") {
                                        let _ = sse_tx.try_send(());
                                    }
                                }
                                _ => break,
                            }
                        }
                    }
                }
                tokio::select! {
                    _ = sse_shutdown.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
            }
        });

        // Trigger one initial sync immediately, then rely on FSEvents + SSE + fallback sweep.
        let _ = wake_tx.try_send(());
        let fallback_interval = if _watcher.is_some() {
            interval.max(Duration::from_secs(3))
        } else {
            interval
        };
        let mut ticker = tokio::time::interval(fallback_interval);
        let settle_tick = interval.min(Duration::from_millis(500));

        loop {
            let has_pending_settle = !self.observed.is_empty() || self.journal.outbox.is_some();
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return Ok(());
                    }
                }
                Some(()) = wake_rx.recv() => {
                    // Drain any burst of coalesced FS events.
                    while wake_rx.try_recv().is_ok() {}
                    self.run_single_tick().await?;
                }
                _ = ticker.tick() => {
                    self.run_single_tick().await?;
                }
                _ = tokio::time::sleep(settle_tick), if has_pending_settle => {
                    self.run_single_tick().await?;
                }
            }
        }
    }

    async fn run_single_tick(&mut self) -> Result<()> {
        if self.is_disconnected() {
            if let Err(err) = self.index_local_only() {
                if err.downcast_ref::<PersistenceError>().is_some() {
                    return Err(err);
                }
                tracing::warn!(error = %err, "disconnected local index pass pending");
            }
            return Ok(());
        }
        if let Err(err) = self.sync_once().await {
            if err.downcast_ref::<PersistenceError>().is_some() {
                return Err(err);
            }
            tracing::warn!(error = %err, "sync pass pending");
        }
        Ok(())
    }

    pub async fn sync_once(&mut self) -> Result<()> {
        let current_root = stat_path(&self.root_path);
        match current_root {
            Ok(st) if same_inode(&st, &self.root_stat) => {}
            _ => bail!("sync root is missing or was replaced; no changes applied"),
        }
        if self.journal.intent.is_some() {
            self.resume_apply().await?;
        }
        if self.journal.outbox.is_none() {
            let changes = self.scan(Instant::now())?;
            if !changes.is_empty() {
                self.journal.outbox = Some(Proposal {
                    id: random_id(),
                    changes,
                });
                self.checkpoint()?;
            }
        }
        if self.journal.outbox.is_some() {
            self.publish().await?;
        }
        let snapshot: Snapshot = self.server.get_json(&self.route("snapshot")).await?;
        let mut paths: Vec<String> = snapshot
            .entries
            .iter()
            .filter_map(|(name, entry)| {
                let applied_rev = self
                    .journal
                    .applied
                    .get(name)
                    .map(|e| e.revision.as_str())
                    .unwrap_or("");
                if entry.revision != applied_rev {
                    Some(name.clone())
                } else {
                    None
                }
            })
            .collect();
        paths.sort_by(|a, b| {
            let left_del = snapshot.entries[a].manifest.is_none();
            let right_del = snapshot.entries[b].manifest.is_none();
            match (left_del, right_del) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => a.cmp(b),
            }
        });
        for name in paths {
            let entry = snapshot.entries[&name].clone();
            if !self.quiesced
                && (contains_git_path(&name)
                    || self.in_git_repo(&name)
                    || has_git_ancestor(&snapshot, &name))
            {
                continue;
            }
            self.begin_apply(entry).await?;
        }
        Ok(())
    }

    async fn publish(&mut self) -> Result<()> {
        let proposal = self.journal.outbox.clone().unwrap();
        let receipt: Receipt = self.server.post_json(&self.route("commit"), &proposal).await?;
        if receipt.result.len() != proposal.changes.len() {
            bail!("invalid commit response");
        }
        for (change, result) in proposal.changes.into_iter().zip(receipt.result.into_iter()) {
            if result.conflict {
                self.journal.applied.insert(
                    change.path.clone(),
                    Entry {
                        path: change.path,
                        revision: change.base,
                        manifest: change.manifest,
                        ..Default::default()
                    },
                );
                tracing::warn!(path = %result.path, "published conflict");
            } else {
                self.journal.applied.insert(change.path, result);
            }
        }
        self.journal.outbox = None;
        self.checkpoint()
    }

    pub(crate) fn scan(&mut self, now: Instant) -> Result<Vec<Change>> {
        let ignore = IgnoreRules::load_from_root(&self.root_path);
        let mut changes = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut skipped: HashSet<String> = HashSet::new();

        let mut iter = WalkDir::new(&self.root_path).follow_links(false).into_iter();
        while let Some(entry_res) = iter.next() {
            let entry = entry_res?;
            let rel_path = entry
                .path()
                .strip_prefix(&self.root_path)
                .unwrap_or(Path::new(""));
            let name = if rel_path.as_os_str().is_empty() {
                ".".to_string()
            } else {
                rel_path.to_string_lossy().replace('\\', "/")
            };
            seen.insert(name.clone());

            let file_type = entry.file_type();
            if file_type.is_dir() {
                if name != "." && (!valid_path(&name) || ignore.is_ignored(&name, true)) {
                    skipped.insert(name);
                    iter.skip_current_dir();
                    continue;
                }
                if let Some(reason) = self.git_defer_reason(&name) {
                    tracing::warn!(path = %name, reason = %reason, "holding Git repository pending");
                    skipped.insert(name);
                    iter.skip_current_dir();
                    continue;
                }
                continue;
            }
            if !valid_path(&name) || !file_type.is_file() || ignore.is_ignored(&name, false) {
                continue;
            }
            if self.quiesced && is_git_operation_marker(&name) {
                bail!("Git operation in progress: {}", name);
            }
            let st = match lstat_in_root(self.root_dir.as_raw_fd(), &name) {
                Ok(s) if is_regular(&s) => s,
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if !self.is_quiet(&name, Some(st), now) {
                continue;
            }
            let manifest = match self.capture(&name, &st) {
                Ok(m) => m,
                Err(err) if err.downcast_ref::<ChangedError>().is_some() => {
                    self.observed.remove(&name);
                    continue;
                }
                Err(err) => return Err(err),
            };
            let base = self.journal.applied.get(&name);
            let unchanged = base
                .and_then(|b| b.manifest.as_ref())
                .map(|m| m.equal_content(&manifest))
                .unwrap_or(false);
            if !unchanged {
                changes.push(Change {
                    path: name,
                    base: base.map(|b| b.revision.clone()).unwrap_or_default(),
                    manifest: Some(manifest),
                });
            }
        }

        let applied_snapshot: Vec<(String, Entry)> = self
            .journal
            .applied
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, base) in applied_snapshot {
            if seen.contains(&name) || base.manifest.is_none() {
                continue;
            }
            let ignored = ignore.is_ignored(&name, false)
                || skipped
                    .iter()
                    .any(|dir| dir == "." || name.starts_with(&format!("{}/", dir)));
            if !ignored
                && (self.quiesced || !contains_git_path(&name))
                && self.is_quiet(&name, None, now)
            {
                changes.push(Change {
                    path: name,
                    base: base.revision,
                    manifest: None,
                });
            }
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(changes)
    }

    pub(crate) fn git_defer_reason(&self, dir: &str) -> Option<String> {
        let git_rel = if dir == "." {
            ".git".to_string()
        } else {
            format!("{}/.git", dir)
        };
        let st = lstat_in_root(self.root_dir.as_raw_fd(), &git_rel).ok()?;
        if !self.quiesced {
            return Some("quiesced-git mode is disabled".to_string());
        }
        if !is_dir(&st) {
            return Some("unsupported .git pointer file (linked worktree or submodule)".to_string());
        }
        if lstat_in_root(
            self.root_dir.as_raw_fd(),
            &format!("{}/objects/info/alternates", git_rel),
        )
        .is_ok()
        {
            return Some("unsupported Git alternates object store".to_string());
        }
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ] {
            if lstat_in_root(self.root_dir.as_raw_fd(), &format!("{}/{}", git_rel, marker)).is_ok() {
                return Some(format!("Git operation in progress ({})", marker));
            }
        }
        let full_git = self.root_path.join(&git_rel);
        for entry in WalkDir::new(&full_git).follow_links(false) {
            match entry {
                Err(e) => return Some(e.to_string()),
                Ok(ent) => {
                    if !ent.file_type().is_dir() {
                        if let Some(fname) = ent.file_name().to_str() {
                            if fname.ends_with(".lock") {
                                return Some(format!("Git lockfile present ({})", fname));
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn in_git_repo(&self, name: &str) -> bool {
        let mut parent = split_parent(name).0;
        loop {
            let git_rel = if parent == "." {
                ".git".to_string()
            } else {
                format!("{}/.git", parent)
            };
            if lstat_in_root(self.root_dir.as_raw_fd(), &git_rel).is_ok() {
                return true;
            }
            if parent == "." {
                return false;
            }
            parent = split_parent(parent).0;
        }
    }

    fn is_quiet(&mut self, name: &str, st: Option<libc::stat>, now: Instant) -> bool {
        if let Some(prev) = self.observed.get(name) {
            let same = match (prev.stat, st) {
                (None, None) => true,
                (Some(a), Some(b)) => same_stat(&a, &b),
                _ => false,
            };
            if same {
                return now.saturating_duration_since(prev.since) >= self.quiet;
            }
        }
        self.observed.insert(
            name.to_string(),
            Observation {
                stat: st,
                since: now,
            },
        );
        false
    }

    fn capture(&self, name: &str, expected: &libc::stat) -> Result<Manifest> {
        let file = open_regular_in_root(self.root_dir.as_raw_fd(), name)?;
        let before = fstat_fd(file.as_raw_fd())?;
        if !is_regular(&before) || !same_stat(expected, &before) {
            return Err(ChangedError.into());
        }
        let manifest = self.store.capture(&file, (before.st_mode as u32) & 0o777)?;
        let after = fstat_fd(file.as_raw_fd())?;
        if !same_stat(&before, &after) {
            return Err(ChangedError.into());
        }
        let named = lstat_in_root(self.root_dir.as_raw_fd(), name)?;
        if !same_stat(&after, &named) {
            return Err(ChangedError.into());
        }
        Ok(manifest)
    }

    fn local_match(&self, name: &str, manifest: Option<&Manifest>) -> bool {
        let st = lstat_in_root(self.root_dir.as_raw_fd(), name);
        match manifest {
            None => matches!(st, Err(e) if e.kind() == io::ErrorKind::NotFound),
            Some(expected) => match st {
                Ok(info) if is_regular(&info) => match self.capture(name, &info) {
                    Ok(actual) => expected.equal_content(&actual),
                    Err(_) => false,
                },
                _ => false,
            },
        }
    }

    async fn begin_apply(&mut self, entry: Entry) -> Result<()> {
        if !valid_path(&entry.path) || !Digest(entry.revision.clone()).valid() {
            bail!("invalid destination from coordinator");
        }
        let prior = self
            .journal
            .applied
            .get(&entry.path)
            .cloned()
            .unwrap_or_default();
        if self.local_match(&entry.path, entry.manifest.as_ref()) {
            self.journal.applied.insert(entry.path.clone(), entry);
            return self.checkpoint();
        }
        if !self.local_match(&entry.path, prior.manifest.as_ref()) {
            return Ok(());
        }
        self.journal.intent = Some(ApplyIntent {
            incoming: entry,
            prior,
            recovery: random_id(),
        });
        self.checkpoint()?;
        self.resume_apply().await
    }

    async fn resume_apply(&mut self) -> Result<()> {
        let intent = self.journal.intent.clone().unwrap();
        let entry = intent.incoming.clone();
        if !self.local_match(&entry.path, entry.manifest.as_ref()) {
            if let Err(err) = self.install(&intent).await {
                if err.downcast_ref::<ChangedError>().is_some() {
                    self.journal.intent = None;
                    return self.checkpoint();
                }
                return Err(anyhow::anyhow!("apply {:?}: {}", entry.path, err));
            }
        }
        let rev = entry.revision.clone();
        let has_manifest = entry.manifest.is_some();
        self.journal.applied.insert(entry.path.clone(), entry.clone());
        self.journal.intent = None;
        self.observed.remove(&entry.path);
        self.checkpoint()?;
        if has_manifest {
            let route = format!("/v1/repos/{}/announce", self.repo_id);
            let _ = self
                .server
                .post_json::<AnnounceRequest, serde_json::Value>(
                    &route,
                    &AnnounceRequest {
                        revisions: vec![rev],
                    },
                )
                .await;
        }
        Ok(())
    }

    async fn install(&self, intent: &ApplyIntent) -> Result<()> {
        let entry = &intent.incoming;
        let staged = if entry.manifest.is_some() {
            Some(
                materialize_for_repo(
                    &self.repo_id,
                    &self.server,
                    &self.store,
                    &self.state_path,
                    entry,
                )
                .await?,
            )
        } else {
            None
        };
        let recovery_path = self.state_path.join("recovery");
        fs::create_dir_all(&recovery_path)?;
        let _ = fs::set_permissions(&recovery_path, fs::Permissions::from_mode(0o700));
        let recovery_dir = open_dir_root(&recovery_path)?;
        sync_directory(&self.state_path)?;

        let (parent_rel, base) = split_parent(&entry.path);
        let parent_dir = open_dir_at(self.root_dir.as_raw_fd(), parent_rel, staged.is_some())?;

        let mut backup = open_regular_at(recovery_dir.as_raw_fd(), &intent.recovery);
        let backup_missing = matches!(
            &backup,
            Err(e) if e.downcast_ref::<io::Error>().map(|io| io.kind() == io::ErrorKind::NotFound).unwrap_or(false)
        );
        if backup_missing && intent.prior.manifest.is_some() {
            if !self.local_match(&entry.path, intent.prior.manifest.as_ref()) {
                return Err(ChangedError.into());
            }
            rename_at(
                parent_dir.as_raw_fd(),
                base,
                recovery_dir.as_raw_fd(),
                &intent.recovery,
            )?;
            recovery_dir.sync_all()?;
            parent_dir.sync_all()?;
            backup = open_regular_at(recovery_dir.as_raw_fd(), &intent.recovery);
        }

        match backup {
            Ok(file) => {
                let st = fstat_fd(file.as_raw_fd())?;
                let actual = self.store.capture(&file, (st.st_mode as u32) & 0o777)?;
                let matches_prior = intent
                    .prior
                    .manifest
                    .as_ref()
                    .map(|m| m.equal_content(&actual))
                    .unwrap_or(false);
                if !matches_prior {
                    match link_at(
                        recovery_dir.as_raw_fd(),
                        &intent.recovery,
                        parent_dir.as_raw_fd(),
                        base,
                    ) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e.into()),
                    }
                    parent_dir.sync_all()?;
                    return Err(ChangedError.into());
                }
            }
            Err(e) => {
                let not_found = e
                    .downcast_ref::<io::Error>()
                    .map(|io| io.kind() == io::ErrorKind::NotFound)
                    .unwrap_or(false);
                if !not_found {
                    return Err(e);
                }
            }
        }

        if let Some(staged_file) = staged {
            match link_path_to_at(staged_file.path(), parent_dir.as_raw_fd(), base) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(ChangedError.into());
                }
                Err(e) => return Err(e.into()),
            }
            parent_dir.sync_all()?;
            return Ok(());
        }
        parent_dir.sync_all()?;
        prune_empty_dirs(self.root_dir.as_raw_fd(), parent_rel);
        Ok(())
    }
}

async fn handle_peer_chunk(
    State(state): State<Arc<PeerServerState>>,
    headers: HeaderMap,
    AxumPath(digest): AxumPath<String>,
) -> Response {
    if state.disconnected.load(Ordering::Relaxed) {
        return (StatusCode::SERVICE_UNAVAILABLE, "mirror is disconnected").into_response();
    }
    let digest_obj = Digest(digest);
    let has_grant = headers
        .get("x-mirror-grant")
        .and_then(|v| v.to_str().ok())
        .map(|grant| {
            verify_chunk_grant(
                &state.peer_secret,
                &digest_obj,
                grant,
                chrono::Utc::now().timestamp(),
            )
        })
        .unwrap_or(false);
    if !has_grant && !authorized(&headers, &state.peer_secret) {
        return (StatusCode::UNAUTHORIZED, "peer authentication required").into_response();
    }
    match state.store.read(&digest_obj) {
        Ok(data) => {
            state.limiter.acquire(data.len()).await;
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(data))
                .unwrap()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Download all available files from a repository into `dest_dir` without failing on single-file outages.
pub async fn materialize_repo_to_dir(
    repo_id: &str,
    server: &Client,
    store: &LocalStore,
    staging: &Path,
    dest_dir: &Path,
) -> Result<MaterializeReport> {
    fs::create_dir_all(dest_dir)?;
    fs::create_dir_all(staging)?;
    let snap_route = if repo_id == DEFAULT_REPO_ID {
        "/v1/snapshot".to_string()
    } else {
        format!("/v1/repos/{}/snapshot", repo_id)
    };
    let snapshot: Snapshot = server.get_json(&snap_route).await?;
    let mut report = MaterializeReport::default();

    for (rel_path, entry) in &snapshot.entries {
        let Some(manifest) = &entry.manifest else {
            continue;
        };
        if !valid_path(rel_path) {
            continue;
        }
        let target = dest_dir.join(rel_path);
        if target.is_file() {
            if let Ok(existing) = fs::read(&target) {
                if existing.len() as i64 == manifest.size
                    && crate::model::hash_bytes(&existing) == manifest.digest
                {
                    report.already_present += 1;
                    continue;
                }
            }
        }
        match materialize_for_repo(repo_id, server, store, staging, entry).await {
            Ok(temp_file) => {
                if let Some(parent) = target.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::copy(temp_file.path(), &target).is_ok() {
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(manifest.mode));
                    report.downloaded += 1;
                } else {
                    report.unavailable.push(rel_path.clone());
                }
            }
            Err(_) => {
                report.unavailable.push(rel_path.clone());
            }
        }
    }
    Ok(report)
}

pub async fn materialize(
    server: &Client,
    store: &LocalStore,
    staging: &Path,
    entry: &Entry,
) -> Result<NamedTempFile> {
    materialize_for_repo(DEFAULT_REPO_ID, server, store, staging, entry).await
}

pub async fn materialize_for_repo(
    repo_id: &str,
    server: &Client,
    store: &LocalStore,
    staging: &Path,
    entry: &Entry,
) -> Result<NamedTempFile> {
    let Some(manifest) = &entry.manifest else {
        bail!("invalid file revision");
    };
    if !Digest(entry.revision.clone()).valid() {
        bail!("invalid file revision");
    }
    manifest.validate()?;
    let mut temp = create_staging_file(staging)?;
    let mut full = Sha256::new();

    let sources_route = if repo_id == DEFAULT_REPO_ID {
        format!("/v1/chunk-sources/{}", entry.revision)
    } else {
        format!("/v1/repos/{}/chunk-sources/{}", repo_id, entry.revision)
    };
    let direct_sources: Option<Arc<ChunkSourcesResponse>> = server
        .get_json::<ChunkSourcesResponse>(&sources_route)
        .await
        .ok()
        .filter(|s| !s.peers.is_empty())
        .map(Arc::new);

    for batch in manifest.chunks.chunks(4) {
        let mut handles = Vec::with_capacity(batch.len());
        for (batch_idx, chunk) in batch.iter().enumerate() {
            let server = server.clone();
            let store = store.clone();
            let rev = entry.revision.clone();
            let repo = repo_id.to_string();
            let chunk = chunk.clone();
            let sources = direct_sources.clone();
            handles.push(tokio::spawn(async move {
                match store.read(&chunk.digest) {
                    Ok(bytes) => Ok(bytes),
                    Err(_) => {
                        // Try direct peer-to-peer chunk download with signed HMAC grant first.
                        if let Some(src) = &sources {
                            if let Some(grant) = src.grants.get(&chunk.digest) {
                                let http = shared_http_client();
                                let n = src.peers.len();
                                for offset in 0..n {
                                    let peer_url = &src.peers[(batch_idx + offset) % n];
                                    let url = format!(
                                        "{}/v1/chunks/{}",
                                        peer_url.trim_end_matches('/'),
                                        chunk.digest
                                    );
                                    if let Ok(resp) =
                                        http.get(&url).header("X-Mirror-Grant", grant).send().await
                                    {
                                        if resp.status().is_success() {
                                            if let Ok(bytes) = resp.bytes().await {
                                                if verify_chunk_bytes(&bytes, &chunk).is_ok() {
                                                    let vec = bytes.to_vec();
                                                    let _ = store.write(&vec)?;
                                                    return Ok::<Vec<u8>, anyhow::Error>(vec);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Fallback to coordinator proxy / cloud backend.
                        let route = if repo == DEFAULT_REPO_ID {
                            format!("/v1/objects/{}/{}", rev, chunk.digest)
                        } else {
                            format!("/v1/repos/{}/objects/{}/{}", repo, rev, chunk.digest)
                        };
                        let bytes = server.get_object(&route, &chunk).await?;
                        let _ = store.write(&bytes)?;
                        Ok::<Vec<u8>, anyhow::Error>(bytes)
                    }
                }
            }));
        }
        for (index, handle) in handles.into_iter().enumerate() {
            let bytes = handle.await??;
            if bytes.len() != batch[index].size {
                bail!("invalid chunk length");
            }
            full.update(&bytes);
            temp.write_all(&bytes)?;
        }
    }

    if Digest(hex::encode(full.finalize())) != manifest.digest {
        bail!("assembled file checksum mismatch");
    }
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(manifest.mode))?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

pub fn random_id() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn within(root: &Path, child: &Path) -> bool {
    child.starts_with(root) && child != root
}

fn contains_git_path(name: &str) -> bool {
    format!("/{}/", name).contains("/.git/")
}

fn has_git_ancestor(snapshot: &Snapshot, name: &str) -> bool {
    let mut parent = split_parent(name).0;
    loop {
        let prefix = if parent == "." {
            ".git/".to_string()
        } else {
            format!("{}/.git/", parent)
        };
        if snapshot
            .entries
            .iter()
            .any(|(cand, entry)| entry.manifest.is_some() && cand.starts_with(&prefix))
        {
            return true;
        }
        if parent == "." {
            return false;
        }
        parent = split_parent(parent).0;
    }
}

fn is_git_operation_marker(name: &str) -> bool {
    if !contains_git_path(name) {
        return false;
    }
    if name.ends_with(".lock") || name.contains("/rebase-") || name.contains("/sequencer/") {
        return true;
    }
    let with_slash = format!("/{}", name);
    for suffix in [
        "/.git/MERGE_HEAD",
        "/.git/CHERRY_PICK_HEAD",
        "/.git/REVERT_HEAD",
        "/.git/BISECT_LOG",
        "/.git/objects/info/alternates",
    ] {
        if with_slash.ends_with(suffix) {
            return true;
        }
    }
    false
}
