use anyhow::{bail, Result};
use async_trait::async_trait;
use mirror_core::agent::{materialize_repo_to_dir, random_id, Agent};
use mirror_core::api::CoordinatorClient;
use mirror_core::coordinator::Coordinator;
use mirror_core::http_util::{ApiError, Client, Device};
use mirror_core::model::{
    hash_bytes, CreateInviteRequest, CreateRepoRequest, Digest, JoinRequest, ObjectVersion,
    UpdateMemberRequest, CHUNK_SIZE,
};
use mirror_core::store::{LocalStore, RetainedStore};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use walkdir::WalkDir;

/// In-memory `RetainedStore` with deterministic fault injection for chaos testing.
struct FaultyRetainedStore {
    objects: Mutex<HashMap<(Digest, String), Vec<u8>>>,
    next_ver: AtomicU64,
    offline: AtomicBool,
    corrupt_reads: Mutex<HashSet<Digest>>,
}

impl FaultyRetainedStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            objects: Mutex::new(HashMap::new()),
            next_ver: AtomicU64::new(1),
            offline: AtomicBool::new(false),
            corrupt_reads: Mutex::new(HashSet::new()),
        })
    }

    fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Relaxed);
    }

    fn corrupt_on_read(&self, digest: Digest) {
        self.corrupt_reads.lock().unwrap().insert(digest);
    }

    fn clear_faults(&self) {
        self.offline.store(false, Ordering::Relaxed);
        self.corrupt_reads.lock().unwrap().clear();
    }
}

#[async_trait]
impl RetainedStore for FaultyRetainedStore {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion> {
        if self.offline.load(Ordering::Relaxed) {
            bail!("simulated cloud offline");
        }
        if &hash_bytes(data) != digest {
            bail!("put digest mismatch");
        }
        let ver = format!("v{}", self.next_ver.fetch_add(1, Ordering::Relaxed));
        self.objects
            .lock()
            .unwrap()
            .insert((digest.clone(), ver.clone()), data.to_vec());
        Ok(ObjectVersion { version: ver })
    }

    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>> {
        if self.offline.load(Ordering::Relaxed) {
            bail!("simulated cloud offline");
        }
        let mut data = self
            .objects
            .lock()
            .unwrap()
            .get(&(digest.clone(), version.version.clone()))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing cloud object"))?;
        if self.corrupt_reads.lock().unwrap().contains(digest) && !data.is_empty() {
            data[0] ^= 0xFF;
        }
        Ok(data)
    }

    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()> {
        let bytes = self.read(digest, version).await?;
        if &hash_bytes(&bytes) != digest {
            bail!("cloud verify checksum mismatch");
        }
        Ok(())
    }
}

struct SimNode {
    id: String,
    #[allow(dead_code)]
    host_id: String,
    #[allow(dead_code)]
    peer_url: String,
    root: PathBuf,
    agent: Agent,
    api: CoordinatorClient,
}

impl SimNode {
    fn write_file(&self, rel: &str, bytes: &[u8]) {
        let full = self.root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, bytes).unwrap();
    }

    fn delete_file(&self, rel: &str) {
        let _ = fs::remove_file(self.root.join(rel));
    }

    fn rename_file(&self, from: &str, to: &str) {
        let dst = self.root.join(to);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::rename(self.root.join(from), dst).unwrap();
    }

    fn read_file(&self, rel: &str) -> Option<Vec<u8>> {
        fs::read(self.root.join(rel)).ok()
    }

    fn tree(&self) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for entry in WalkDir::new(&self.root).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&self.root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel.starts_with(".mirror-") {
                continue;
            }
            out.insert(rel, fs::read(entry.path()).unwrap());
        }
        out
    }

    async fn settle_and_sync(&mut self) -> Result<()> {
        self.agent.sync_once().await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        self.agent.sync_once().await
    }
}

struct TestCluster {
    dir: TempDir,
    repo_id: String,
    base_url: String,
    peer_secret: String,
    admin_api: CoordinatorClient,
    nodes: Vec<SimNode>,
}

impl TestCluster {
    async fn start(
        repo_id: &str,
        min_copies: u32,
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
    ) -> Self {
        let dir = TempDir::new().unwrap();
        let admin_secret = random_id();
        let peer_secret = random_id();
        let coord = Coordinator::open_sqlite(
            dir.path().join("coord.sqlite"),
            dir.path().join("staging"),
            vec![Device {
                id: "admin".into(),
                secret: admin_secret.clone(),
                peer: String::new(),
                write: true,
                principal: "owner".into(),
                device_name: "Admin".into(),
                host_id: "host-admin".into(),
                role: "admin".into(),
                revoked: false,
                repos: vec![],
            }],
            peer_secret.clone(),
            cloud,
            cloud_external,
            "http://127.0.0.1:0".into(),
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{}", addr);
        let router = coord.router();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let admin_api = CoordinatorClient::new(&base_url, &admin_secret);
        admin_api
            .create_repo(&CreateRepoRequest {
                id: repo_id.to_string(),
                name: format!("Repo {}", repo_id),
                min_independent_copies: min_copies.max(1),
            })
            .await
            .unwrap();

        Self {
            dir,
            repo_id: repo_id.to_string(),
            base_url,
            peer_secret,
            admin_api,
            nodes: Vec::new(),
        }
    }

    async fn add_node(&mut self, id: &str, host_id: &str, role: &str) -> usize {
        let root = self.dir.path().join(format!("root-{}", id));
        let state = self.dir.path().join(format!("state-{}", id));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state).unwrap();

        let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer_listener.local_addr().unwrap();
        let peer_url = format!("http://{}", peer_addr);

        let invite = self
            .admin_api
            .repo(&self.repo_id)
            .create_invite(&CreateInviteRequest {
                role: role.to_string(),
                ttl_seconds: 3600,
                max_uses: 1,
                advertise_server: self.base_url.clone(),
            })
            .await
            .unwrap();

        let joined = CoordinatorClient::new(&self.base_url, "")
            .join(&JoinRequest {
                invite_code: invite.invite.code,
                repo_id: self.repo_id.clone(),
                device_id: id.to_string(),
                device_name: format!("Node {}", id),
                principal: "sim".into(),
                host_id: host_id.to_string(),
                peer_url: peer_url.clone(),
            })
            .await
            .unwrap();

        let agent = Agent::open_for_repo(
            &self.repo_id,
            &root,
            &state,
            joined.peer_secret,
            Client::new(&self.base_url, &joined.secret),
            Duration::from_millis(15),
            false,
        )
        .unwrap();

        let peer_router = agent.peer_router();
        tokio::spawn(async move {
            let _ = axum::serve(peer_listener, peer_router).await;
        });

        let api = CoordinatorClient::new(&self.base_url, &joined.secret);
        let idx = self.nodes.len();
        self.nodes.push(SimNode {
            id: id.to_string(),
            host_id: host_id.to_string(),
            peer_url,
            root,
            agent,
            api,
        });
        idx
    }

    async fn converge_connected(&mut self, rounds: usize) {
        for _ in 0..rounds {
            for node in &mut self.nodes {
                if !node.agent.is_disconnected() {
                    node.agent.sync_once().await.unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        // Final pull pass so all nodes apply the last committed sequence.
        for node in &mut self.nodes {
            if !node.agent.is_disconnected() {
                node.agent.sync_once().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn sim_three_way_concurrent_convergence() {
    let mut cluster = TestCluster::start("tri", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;
    let c = cluster.add_node("gamma", "host-c", "write").await;

    // Seed initial files from A and converge across A, B, C.
    cluster.nodes[a].write_file("shared.txt", b"v1");
    cluster.nodes[a].write_file("rename-me.txt", b"stay");
    cluster.nodes[a].write_file("delete-me.txt", b"bye");
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[a].tree(), cluster.nodes[b].tree());
    assert_eq!(cluster.nodes[b].tree(), cluster.nodes[c].tree());

    // Concurrent edits on all 3 nodes before anyone syncs:
    // A edits shared.txt, B edits shared.txt differently (conflict!), C renames & deletes.
    cluster.nodes[a].write_file("shared.txt", b"from-alpha");
    cluster.nodes[b].write_file("shared.txt", b"from-beta");
    cluster.nodes[c].rename_file("rename-me.txt", "nested/renamed.txt");
    cluster.nodes[c].delete_file("delete-me.txt");

    cluster.converge_connected(4).await;

    let tree_a = cluster.nodes[a].tree();
    let tree_b = cluster.nodes[b].tree();
    let tree_c = cluster.nodes[c].tree();
    assert_eq!(tree_a, tree_b, "alpha and beta must converge identically");
    assert_eq!(tree_b, tree_c, "beta and gamma must converge identically");

    // Verify conflict copy preserved both edits, rename succeeded, and delete propagated.
    assert_eq!(tree_a.get("shared.txt").unwrap(), b"from-alpha");
    let conflict_key = tree_a
        .keys()
        .find(|k| k.starts_with("shared.txt.conflict-beta-"))
        .expect("conflict copy must preserve beta edit");
    assert_eq!(tree_a.get(conflict_key).unwrap(), b"from-beta");
    assert_eq!(tree_a.get("nested/renamed.txt").unwrap(), b"stay");
    assert!(!tree_a.contains_key("rename-me.txt"));
    assert!(!tree_a.contains_key("delete-me.txt"));
}

#[tokio::test]
async fn sim_partition_disconnect_offline_index_and_reconnect() {
    let mut cluster = TestCluster::start("part", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;
    let c = cluster.add_node("gamma", "host-c", "write").await;

    cluster.nodes[a].write_file("doc.txt", b"base");
    cluster.converge_connected(3).await;

    // Disconnect B: local edits are indexed offline while peer HTTP server returns 503.
    cluster.nodes[b].agent.set_disconnected(true);
    cluster.nodes[b].write_file("offline-from-b.txt", b"queued-offline");
    let _ = cluster.nodes[b].agent.index_local_only().unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let queued = cluster.nodes[b].agent.index_local_only().unwrap();
    assert_eq!(queued, 1);

    // While B is disconnected, A & C keep syncing new files.
    cluster.nodes[a].write_file("from-a.txt", b"online-a");
    cluster.nodes[c].write_file("from-c.txt", b"online-c");
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[a].read_file("from-c.txt").unwrap(), b"online-c");
    assert!(cluster.nodes[a].read_file("offline-from-b.txt").is_none());

    // Reconnect B: queued offline outbox commits and all 3 converge.
    cluster.nodes[b].agent.set_disconnected(false);
    cluster.converge_connected(4).await;
    assert_eq!(cluster.nodes[a].tree(), cluster.nodes[b].tree());
    assert_eq!(cluster.nodes[b].tree(), cluster.nodes[c].tree());
    assert_eq!(
        cluster.nodes[c].read_file("offline-from-b.txt").unwrap(),
        b"queued-offline"
    );
}

#[tokio::test]
async fn sim_durability_floor_two_copies_and_peer_failover() {
    let mut cluster = TestCluster::start("dur2", 2, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;
    let c = cluster.add_node("gamma", "host-c", "write").await;

    // Disconnect C so only A and B hold the file (only 1 external copy for A).
    cluster.nodes[c].agent.set_disconnected(true);
    cluster.nodes[a].write_file("important.bin", b"durable-payload");
    cluster.converge_connected(3).await;

    let snap = cluster.nodes[a].api.repo("dur2").snapshot().await.unwrap();
    let rev = snap.entries.get("important.bin").unwrap().revision.clone();

    // With min_independent_copies = 2, A only has 1 external host (host-b) -> MUST fail closed.
    assert!(
        cluster.nodes[a]
            .api
            .repo("dur2")
            .verify_protection(&rev)
            .await
            .is_err(),
        "must refuse offload when fewer than 2 external copies exist"
    );

    // Bring C online (host-c) -> now A has 2 external hosts (host-b + host-c) -> protection succeeds!
    cluster.nodes[c].agent.set_disconnected(false);
    cluster.converge_connected(3).await;
    cluster.nodes[a]
        .api
        .repo("dur2")
        .verify_protection(&rev)
        .await
        .expect("protection must succeed with 2 independent external hosts");

    // Take B offline -> peer chunk check for B now returns 503 -> must fail closed immediately!
    cluster.nodes[b].agent.set_disconnected(true);
    assert!(
        cluster.nodes[a]
            .api
            .repo("dur2")
            .verify_protection(&rev)
            .await
            .is_err(),
        "must fail closed immediately once a peer goes offline"
    );
}

#[tokio::test]
async fn sim_revocation_mid_sync_blocks_commit_and_reads() {
    let mut cluster = TestCluster::start("revk", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let c = cluster.add_node("gamma", "host-c", "write").await;

    cluster.nodes[a].write_file("seed.txt", b"hello");
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[c].read_file("seed.txt").unwrap(), b"hello");

    // Admin revokes gamma.
    cluster
        .admin_api
        .repo("revk")
        .update_member(
            &cluster.nodes[c].id,
            &UpdateMemberRequest {
                role: None,
                revoked: Some(true),
                peer: None,
            },
        )
        .await
        .unwrap();

    // Gamma writes a local file and attempts to sync -> must be rejected (401/403).
    cluster.nodes[c].write_file("rogue.txt", b"should-not-commit");
    let err = cluster.nodes[c].settle_and_sync().await.unwrap_err();
    let api_err = err.downcast_ref::<ApiError>().expect("ApiError");
    assert!(api_err.is_unauthorized());

    // Alpha never sees rogue.txt.
    let snap = cluster.nodes[a].api.repo("revk").snapshot().await.unwrap();
    assert!(!snap.entries.contains_key("rogue.txt"));
}

#[tokio::test]
async fn sim_destroy_materialize_and_disconnect_delete() {
    let mut cluster = TestCluster::start("dest", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;

    cluster.nodes[a].write_file("keep-a.txt", b"from-alpha");
    cluster.nodes[a].settle_and_sync().await.unwrap();

    // Beta creates a file while Alpha hasn't pulled it yet, then Beta goes offline.
    cluster.nodes[b].write_file("only-on-b.txt", b"lost-when-b-offline");
    cluster.nodes[b].settle_and_sync().await.unwrap();
    cluster.nodes[b].agent.set_disconnected(true);

    // Materialize repo to a fresh directory: keep-a.txt succeeds from alpha, only-on-b.txt reported unavailable.
    let mat_dir = cluster.dir.path().join("materialized-dest");
    let report = materialize_repo_to_dir(
        "dest",
        cluster.nodes[a].api.raw(),
        &LocalStore::new(cluster.dir.path().join("mat-chunks")),
        &cluster.dir.path().join("mat-stage"),
        &mat_dir,
    )
    .await
    .unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(report.unavailable, vec!["only-on-b.txt"]);
    assert_eq!(fs::read(mat_dir.join("keep-a.txt")).unwrap(), b"from-alpha");

    // Disconnect & Delete on beta: beta deletes its local folder while disconnected -> alpha is unaffected.
    fs::remove_dir_all(&cluster.nodes[b].root).unwrap();
    let snap = cluster.nodes[a].api.repo("dest").snapshot().await.unwrap();
    assert!(snap.entries.contains_key("keep-a.txt"));
}

#[tokio::test]
async fn sim_multi_chunk_streaming_and_chaos_cloud_failover() {
    let cloud = FaultyRetainedStore::new();
    let mut cluster = TestCluster::start("chaos", 1, Some(cloud.clone()), true).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;

    // 9.5 MiB payload -> 3 chunks (4 MiB + 4 MiB + 1.5 MiB).
    let size = CHUNK_SIZE * 2 + (CHUNK_SIZE / 2);
    let payload: Vec<u8> = (0..size).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
    let chunk1_digest = hash_bytes(&payload[CHUNK_SIZE..CHUNK_SIZE * 2]);

    cluster.nodes[a].write_file("big.bin", &payload);
    cluster.nodes[a].settle_and_sync().await.unwrap();

    // Inject bit-flip corruption on chunk 1 in cloud! Coordinator must reject corrupt cloud bytes
    // and transparently fail over to healthy peer alpha so beta gets exact bytes.
    cloud.corrupt_on_read(chunk1_digest.clone());
    cluster.nodes[b].agent.sync_once().await.unwrap();
    assert_eq!(cluster.nodes[b].read_file("big.bin").unwrap(), payload);

    // Clear cloud corruption and take alpha offline -> verify a fresh node C restores from cloud alone!
    cloud.clear_faults();
    cluster.nodes[a].agent.set_disconnected(true);
    cluster.nodes[b].agent.set_disconnected(true);
    let c = cluster.add_node("gamma", "host-c", "read").await;
    cluster.nodes[c].agent.sync_once().await.unwrap();
    assert_eq!(cluster.nodes[c].read_file("big.bin").unwrap(), payload);

    // If ALL peers (a, b, c) and cloud are offline, fail closed cleanly (error, never partial/corrupt data).
    cluster.nodes[c].agent.set_disconnected(true);
    cloud.set_offline(true);
    let d = cluster.add_node("delta", "host-d", "read").await;
    assert!(cluster.nodes[d].agent.sync_once().await.is_err());
    assert!(cluster.nodes[d].read_file("big.bin").is_none());
}

#[tokio::test]
async fn sim_five_way_mesh_fanout() {
    let mut cluster = TestCluster::start("mesh5", 1, None, false).await;
    for i in 0..5 {
        cluster
            .add_node(&format!("node-{}", i), &format!("host-{}", i), "write")
            .await;
    }

    // Each of the 5 nodes writes its own unique file concurrently.
    for i in 0..5 {
        cluster.nodes[i].write_file(
            &format!("from-node-{}.txt", i),
            format!("payload-{}", i).as_bytes(),
        );
    }
    cluster.converge_connected(4).await;

    let expected = cluster.nodes[0].tree();
    assert_eq!(expected.len(), 5);
    for i in 1..5 {
        assert_eq!(cluster.nodes[i].tree(), expected);
    }

    let avail = cluster
        .admin_api
        .repo("mesh5")
        .availability()
        .await
        .unwrap();
    assert_eq!(avail.items.len(), 5);
    for item in &avail.items {
        assert_eq!(item.peers.len(), 5, "all 5 nodes must announce {}", item.path);
    }
    let _ = &cluster.peer_secret;
}

#[tokio::test]
async fn sim_mirrorignore_and_sse_event_stream() {
    let mut cluster = TestCluster::start("ign", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;

    // Subscribe to the real SSE event stream before alpha commits.
    let sse_url = format!("{}/v1/repos/ign/events", cluster.base_url);
    let sse_token = cluster.nodes[b].api.raw().secret.clone();
    let sse_task = tokio::spawn(async move {
        let mut resp = reqwest::Client::new()
            .get(&sse_url)
            .header("Authorization", format!("Bearer {}", sse_token))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success());
        let mut collected = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(Some(chunk))) =
                tokio::time::timeout(Duration::from_millis(500), resp.chunk()).await
            {
                collected.push_str(&String::from_utf8_lossy(&chunk));
                if collected.contains("kept.txt") {
                    return collected;
                }
            }
        }
        collected
    });

    // Give the SSE connection a moment to register on the broadcast channel.
    tokio::time::sleep(Duration::from_millis(50)).await;

    cluster.nodes[a].write_file(".mirrorignore", b"*.log\nbuild/\n!keep.log\n");
    cluster.nodes[a].write_file("kept.txt", b"sync-me");
    cluster.nodes[a].write_file("debug.log", b"ignore-me");
    cluster.nodes[a].write_file("keep.log", b"negated-keep");
    cluster.nodes[a].write_file("build/artifact.o", b"ignore-dir");
    cluster.converge_connected(3).await;

    // Beta receives .mirrorignore, kept.txt, and keep.log, but NOT debug.log or build/artifact.o.
    assert_eq!(cluster.nodes[b].read_file("kept.txt").unwrap(), b"sync-me");
    assert_eq!(cluster.nodes[b].read_file("keep.log").unwrap(), b"negated-keep");
    assert!(cluster.nodes[b].read_file(".mirrorignore").is_some());
    assert!(cluster.nodes[b].read_file("debug.log").is_none());
    assert!(cluster.nodes[b].read_file("build/artifact.o").is_none());

    // Confirm real-time SSE stream delivered the commit event for kept.txt.
    let sse_body = sse_task.await.unwrap();
    assert!(
        sse_body.contains("kept.txt"),
        "expected SSE event for kept.txt, got: {}",
        sse_body
    );
}

#[tokio::test]
async fn sim_direct_p2p_chunk_grants_and_gc() {
    let mut cluster = TestCluster::start("p2p", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;

    cluster.nodes[a].write_file("direct.bin", b"direct-peer-bytes-v1");
    cluster.nodes[a].settle_and_sync().await.unwrap();

    let snap = cluster.nodes[b].api.repo("p2p").snapshot().await.unwrap();
    let entry = snap.entries.get("direct.bin").unwrap();
    let sources = cluster.nodes[b]
        .api
        .repo("p2p")
        .chunk_sources(&entry.revision)
        .await
        .unwrap();
    assert_eq!(sources.peers.len(), 1);
    assert_eq!(sources.peers[0], cluster.nodes[a].peer_url);

    let chunk_digest = &entry.manifest.as_ref().unwrap().chunks[0].digest;
    let grant = sources.grants.get(chunk_digest).expect("signed grant");

    // Valid grant succeeds directly against alpha's peer server without bearer secret!
    let direct_url = format!("{}/v1/chunks/{}", sources.peers[0], chunk_digest);
    let ok_resp = reqwest::Client::new()
        .get(&direct_url)
        .header("X-Mirror-Grant", grant)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status().as_u16(), 200);
    assert_eq!(ok_resp.bytes().await.unwrap().as_ref(), b"direct-peer-bytes-v1");

    // Tampered grant must be rejected with 401.
    let bad_resp = reqwest::Client::new()
        .get(&direct_url)
        .header("X-Mirror-Grant", format!("{}0", grant))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status().as_u16(), 401);

    // Sync beta (exercises direct P2P path in materialize_for_repo) and then overwrite + GC!
    cluster.nodes[b].agent.sync_once().await.unwrap();
    assert_eq!(
        cluster.nodes[b].read_file("direct.bin").unwrap(),
        b"direct-peer-bytes-v1"
    );

    cluster.nodes[a].write_file("direct.bin", b"direct-peer-bytes-v2");
    cluster.converge_connected(3).await;
    let gc = cluster.nodes[b]
        .agent
        .gc_unreferenced_chunks(Duration::ZERO)
        .unwrap();
    assert_eq!(gc.removed, 1, "old v1 chunk must be reclaimed by GC");
    assert_eq!(gc.kept, 1, "live v2 chunk must be kept");
}

#[tokio::test]
async fn sim_pinned_tls_invite_and_fingerprint_mismatch_rejected() {
    use mirror_core::model::InviteToken;
    use mirror_core::tls::{ensure_self_signed_identity, serve_axum_tls, server_acceptor};

    let tmp = TempDir::new().unwrap();
    let identity = ensure_self_signed_identity(tmp.path(), &[]).unwrap();
    assert!(identity.fingerprint.starts_with("sha256:"));

    // Reloading from the same directory must return the exact same persistent certificate.
    let reloaded = ensure_self_signed_identity(tmp.path(), &[]).unwrap();
    assert_eq!(reloaded.fingerprint, identity.fingerprint);

    let admin_secret = random_id();
    let peer_secret = random_id();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let https_url = format!("https://127.0.0.1:{}", addr.port());

    let coord = Coordinator::open_sqlite_configured(
        mirror_core::coordinator::SqliteCoordinatorOptions {
            db_path: tmp.path().join("coord.sqlite"),
            staging_dir: tmp.path().join("staging"),
            devices: vec![Device {
                id: "admin".into(),
                secret: admin_secret.clone(),
                peer: String::new(),
                write: true,
                principal: "owner".into(),
                device_name: "TLS Admin".into(),
                host_id: "host-tls".into(),
                role: "admin".into(),
                revoked: false,
                repos: vec![],
            }],
            peer_secret,
            cloud: None,
            cloud_external: false,
            advertise_url: https_url.clone(),
            cert_fingerprint: identity.fingerprint.clone(),
        },
    )
    .unwrap();

    let acceptor = server_acceptor(&identity).unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let router = coord.clone().router();
    tokio::spawn(async move {
        let _ = serve_axum_tls(listener, router, acceptor, rx).await;
    });

    // Pinned client with exact fingerprint succeeds over HTTPS!
    let pinned_admin =
        CoordinatorClient::new_pinned(&https_url, &admin_secret, &identity.fingerprint).unwrap();
    let health = pinned_admin.health().await.unwrap();
    assert_eq!(health.status, "ok");

    // Invite created by TLS coordinator embeds cert_fingerprint cleanly in mm1: key.
    let inv = pinned_admin
        .repo("default")
        .create_invite(&CreateInviteRequest {
            role: "read".into(),
            ttl_seconds: 300,
            max_uses: 1,
            advertise_server: https_url.clone(),
        })
        .await
        .unwrap();
    let decoded = InviteToken::decode(&inv.key).unwrap();
    assert_eq!(decoded.cert_fingerprint, identity.fingerprint);

    // Pinned join using decoded token succeeds over HTTPS.
    let joiner =
        CoordinatorClient::new_pinned(&decoded.server, "", &decoded.cert_fingerprint).unwrap();
    let joined = joiner
        .join(&JoinRequest {
            invite_code: decoded.invite_code,
            repo_id: decoded.repo_id,
            device_id: "tls-client".into(),
            device_name: "TLS Client".into(),
            principal: "alice".into(),
            host_id: "host-client".into(),
            peer_url: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(joined.device_id, "tls-client");

    // Wrong fingerprint MUST fail TLS verification!
    let wrong_fp = format!("sha256:{}", "0".repeat(64));
    let bad_client = CoordinatorClient::new_pinned(&https_url, "", &wrong_fp).unwrap();
    assert!(
        bad_client.health().await.is_err(),
        "mismatched TLS fingerprint must be rejected"
    );

    let _ = tx.send(true);
}

#[tokio::test]
async fn sim_restore_revision_and_resolve_conflict() {
    let mut cluster = TestCluster::start("hist", 1, None, false).await;
    let a = cluster.add_node("alpha", "host-a", "write").await;
    let b = cluster.add_node("beta", "host-b", "write").await;

    // Create v1, converge, then overwrite with v2.
    cluster.nodes[a].write_file("notes.txt", b"version-one");
    cluster.converge_connected(3).await;
    let v1_rev = cluster
        .admin_api
        .repo("hist")
        .snapshot()
        .await
        .unwrap()
        .entries["notes.txt"]
        .revision
        .clone();

    cluster.nodes[a].write_file("notes.txt", b"version-two");
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[b].read_file("notes.txt").unwrap(), b"version-two");

    // Restore v1 via API -> both nodes converge back to version-one!
    cluster
        .admin_api
        .repo("hist")
        .restore_revision("notes.txt", &v1_rev)
        .await
        .unwrap();
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[a].read_file("notes.txt").unwrap(), b"version-one");
    assert_eq!(cluster.nodes[b].read_file("notes.txt").unwrap(), b"version-one");

    // Create a real conflict on notes.txt between alpha and beta.
    cluster.nodes[a].write_file("notes.txt", b"alpha-conflict");
    cluster.nodes[b].write_file("notes.txt", b"beta-conflict");
    cluster.converge_connected(4).await;

    let snap = cluster.admin_api.repo("hist").snapshot().await.unwrap();
    let conflict_path = snap
        .entries
        .keys()
        .find(|k| k.starts_with("notes.txt.conflict-"))
        .cloned()
        .expect("expected conflict copy");

    // Resolve using `keep-conflict`: beta's edit becomes notes.txt and conflict copy is deleted.
    cluster
        .admin_api
        .repo("hist")
        .resolve_conflict(&conflict_path, "keep-conflict")
        .await
        .unwrap();
    cluster.converge_connected(3).await;
    assert_eq!(cluster.nodes[a].read_file("notes.txt").unwrap(), b"beta-conflict");
    assert_eq!(cluster.nodes[b].read_file("notes.txt").unwrap(), b"beta-conflict");
    assert!(cluster.nodes[a].read_file(&conflict_path).is_none());
    assert!(cluster.nodes[b].read_file(&conflict_path).is_none());
}
