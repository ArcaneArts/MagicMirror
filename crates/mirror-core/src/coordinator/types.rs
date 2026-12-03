use crate::http_util::Device;
use crate::model::{ActivityEvent, Digest, Entry, InviteRecord, RepoConfig, RepoEvent, Snapshot};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::Mutex as StdMutex;
use tokio::sync::broadcast;

pub const DEFAULT_REPO_ID: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(rename = "bodyHash")]
    pub body_hash: Digest,
    pub result: Vec<Entry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Ledger {
    pub head: Snapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<Snapshot>,
    #[serde(default)]
    pub history: BTreeMap<String, Entry>,
    #[serde(default)]
    pub receipts: BTreeMap<String, Receipt>,
}

impl Ledger {
    pub(crate) fn projected(&mut self) -> &mut Snapshot {
        if self.projection.is_none() {
            let mut entries = BTreeMap::new();
            for (name, entry) in &self.head.entries {
                if entry.manifest.is_none() || entry.protected() {
                    entries.insert(name.clone(), entry.clone());
                }
            }
            self.projection = Some(Snapshot {
                sequence: self.head.sequence,
                entries,
            });
        }
        self.projection.as_mut().unwrap()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct RepoState {
    #[serde(default)]
    pub config: RepoConfig,
    #[serde(default)]
    pub ledger: Ledger,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ClusterState {
    #[serde(default)]
    pub repos: BTreeMap<String, RepoState>,
    #[serde(default)]
    pub devices: BTreeMap<String, Device>,
    #[serde(default)]
    pub invites: BTreeMap<String, InviteRecord>,
}

impl ClusterState {
    pub(crate) fn ensure_default_repo(&mut self) {
        self.repos
            .entry(DEFAULT_REPO_ID.to_string())
            .or_insert_with(|| RepoState {
                config: RepoConfig {
                    id: DEFAULT_REPO_ID.into(),
                    name: "Default Collection".into(),
                    min_independent_copies: 1,
                    created_at: Utc::now().timestamp(),
                },
                ledger: Ledger::default(),
            });
    }
}

pub(crate) struct Telemetry {
    pub(crate) started_at: i64,
    pub(crate) bytes_served: AtomicU64,
    last_seen: StdMutex<HashMap<String, i64>>,
    events: StdMutex<HashMap<String, VecDeque<ActivityEvent>>>,
    events_tx: broadcast::Sender<RepoEvent>,
}

impl Telemetry {
    pub(crate) fn new() -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            started_at: Utc::now().timestamp(),
            bytes_served: AtomicU64::new(0),
            last_seen: StdMutex::new(HashMap::new()),
            events: StdMutex::new(HashMap::new()),
            events_tx,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<RepoEvent> {
        self.events_tx.subscribe()
    }

    pub(crate) fn publish_event(&self, repo_id: &str, sequence: u64, kind: &str, path: &str) {
        let _ = self.events_tx.send(RepoEvent {
            repo_id: repo_id.to_string(),
            sequence,
            kind: kind.to_string(),
            path: path.to_string(),
            timestamp: Utc::now().timestamp(),
        });
    }

    pub(crate) fn touch_device(&self, device_id: &str) {
        if let Ok(mut map) = self.last_seen.lock() {
            map.insert(device_id.to_string(), Utc::now().timestamp());
        }
    }

    pub(crate) fn last_seen_of(&self, device_id: &str) -> i64 {
        self.last_seen
            .lock()
            .ok()
            .and_then(|m| m.get(device_id).copied())
            .unwrap_or(0)
    }

    pub(crate) fn record_event(
        &self,
        repo_id: &str,
        kind: &str,
        path: &str,
        detail: &str,
        bytes: i64,
    ) {
        if let Ok(mut map) = self.events.lock() {
            let queue = map.entry(repo_id.to_string()).or_default();
            queue.push_front(ActivityEvent {
                timestamp: Utc::now().timestamp(),
                kind: kind.to_string(),
                path: path.to_string(),
                detail: detail.to_string(),
                bytes,
            });
            while queue.len() > 50 {
                queue.pop_back();
            }
        }
    }

    pub(crate) fn recent_events(&self, repo_id: &str) -> Vec<ActivityEvent> {
        self.events
            .lock()
            .ok()
            .and_then(|m| m.get(repo_id).map(|q| q.iter().cloned().collect()))
            .unwrap_or_default()
    }
}
