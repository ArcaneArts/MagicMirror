use crate::agent::{random_id, Agent, ApplyIntent};
use crate::coordinator::{merge, replay, validate_tree, Coordinator, Ledger, Receipt};
use crate::http_util::{authorized, Client};
use crate::model::{
    hash_bytes, valid_path, Change, Chunk, Digest, Entry, Manifest, ObjectVersion, Proposal,
    Snapshot, CHUNK_SIZE,
};
use crate::s3::s3_eligible_for_external_placement;
use crate::store::{LocalStore, RetainedStore};
use anyhow::{bail, Result};
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[test]
fn test_path_and_manifest_validation() {
    for valid in [
        "hello.txt",
        "a/b/c.bin",
        "dir/.git/HEAD",
        "file.conflict-beta-0123456789",
    ] {
        assert!(valid_path(valid), "expected valid path {:?}", valid);
    }
    let too_long = "a".repeat(256);
    for invalid in [
        "",
        ".",
        "..",
        "/etc/passwd",
        "../escape",
        "a/../b",
        "a/b/",
        "bad\\slash",
        "bad\0nul",
        "bad\nline",
        ".mirror-temp",
        "dir/.mirror-staging",
        too_long.as_str(),
    ] {
        assert!(!valid_path(invalid), "expected invalid path {:?}", invalid);
    }

    let empty = Manifest {
        digest: hash_bytes(&[]),
        size: 0,
        mode: 0o644,
        chunks: vec![],
    };
    assert!(empty.validate().is_ok());

    let bad_empty = Manifest {
        digest: hash_bytes(b"x"),
        size: 0,
        mode: 0o644,
        chunks: vec![],
    };
    assert!(bad_empty.validate().is_err());

    let chunk1 = vec![b'a'; CHUNK_SIZE];
    let chunk2 = b"tail".to_vec();
    let mut full = chunk1.clone();
    full.extend_from_slice(&chunk2);
    let multi = Manifest {
        digest: hash_bytes(&full),
        size: full.len() as i64,
        mode: 0o755,
        chunks: vec![
            Chunk {
                digest: hash_bytes(&chunk1),
                size: chunk1.len(),
            },
            Chunk {
                digest: hash_bytes(&chunk2),
                size: chunk2.len(),
            },
        ],
    };
    assert!(multi.validate().is_ok());

    let bad_non_final = Manifest {
        digest: multi.digest.clone(),
        size: 10,
        mode: 0o644,
        chunks: vec![
            Chunk {
                digest: hash_bytes(b"12345"),
                size: 5,
            },
            Chunk {
                digest: hash_bytes(b"67890"),
                size: 5,
            },
        ],
    };
    assert!(bad_non_final.validate().is_err());

    let mut bad_mode = empty.clone();
    bad_mode.mode = 0o1000;
    assert!(bad_mode.validate().is_err());
}

#[test]
fn test_local_store_capture_read_and_corruption() {
    let dir = TempDir::new().unwrap();
    let store = LocalStore::new(dir.path().join("chunks"));

    let empty = store.capture(Cursor::new(Vec::<u8>::new()), 0o644).unwrap();
    assert!(empty.validate().is_ok());
    assert_eq!(empty.size, 0);
    assert!(empty.chunks.is_empty());

    let mut payload = vec![b'z'; CHUNK_SIZE];
    payload.extend_from_slice(b"end");
    let manifest = store.capture(Cursor::new(&payload), 0o755).unwrap();
    assert!(manifest.validate().is_ok());
    assert_eq!(manifest.chunks.len(), 2);
    assert_eq!(manifest.mode, 0o755);
    assert_eq!(manifest.digest, hash_bytes(&payload));

    let got = store.read(&manifest.chunks[1].digest).unwrap();
    assert_eq!(got, b"end");

    let corrupt_path = store.directory.join(manifest.chunks[1].digest.as_str());
    fs::write(&corrupt_path, b"bad").unwrap();
    assert!(store.read(&manifest.chunks[1].digest).is_err());
}

#[test]
fn test_s3_eligibility_rejects_same_host_and_http() {
    for endpoint in [
        "http://127.0.0.1:9000",
        "https://127.0.0.1:9000",
        "https://[::1]:9000",
        "https://localhost:9000",
        "http://example.com:9000",
        "not-a-url",
    ] {
        assert!(
            !s3_eligible_for_external_placement(endpoint),
            "expected {:?} ineligible",
            endpoint
        );
    }
}

fn make_manifest(data: &[u8], mode: u32) -> Manifest {
    let chunks = if data.is_empty() {
        vec![]
    } else {
        vec![Chunk {
            digest: hash_bytes(data),
            size: data.len(),
        }]
    };
    Manifest {
        digest: hash_bytes(data),
        size: data.len() as i64,
        mode,
        chunks,
    }
}

fn protect_entry(mut entry: Entry, version: &str) -> Entry {
    if let Some(m) = &entry.manifest {
        for chunk in &m.chunks {
            entry.cloud.insert(
                chunk.digest.clone(),
                ObjectVersion {
                    version: version.to_string(),
                },
            );
        }
    }
    entry.cloud_catalog = Some(ObjectVersion {
        version: format!("{}-cat", version),
    });
    entry
}

#[test]
fn test_merge_conflicts_protection_and_collisions() {
    let mut state = Ledger::default();

    let m1 = make_manifest(b"v1", 0o644);
    let r1 = hash_bytes(b"r1").0;
    let e1 = protect_entry(
        Entry {
            path: "doc.txt".into(),
            revision: r1.clone(),
            manifest: Some(m1.clone()),
            origin: "alpha".into(),
            ..Default::default()
        },
        "v1",
    );
    let res = merge(
        &mut state,
        "alpha",
        &[Change {
            path: "doc.txt".into(),
            base: "".into(),
            manifest: Some(m1.clone()),
        }],
        vec![e1],
    )
    .unwrap();
    assert!(!res[0].conflict);
    assert_eq!(state.projected().entries["doc.txt"].revision, r1);

    // Unprotected update advances Head but preserves last protected revision in Projection.
    let m2 = make_manifest(b"v2", 0o644);
    let r2 = hash_bytes(b"r2").0;
    let e2 = Entry {
        path: "doc.txt".into(),
        revision: r2.clone(),
        manifest: Some(m2.clone()),
        origin: "alpha".into(),
        ..Default::default()
    };
    merge(
        &mut state,
        "alpha",
        &[Change {
            path: "doc.txt".into(),
            base: r1.clone(),
            manifest: Some(m2.clone()),
        }],
        vec![e2],
    )
    .unwrap();
    assert_eq!(state.head.entries["doc.txt"].revision, r2);
    assert_eq!(state.projected().entries["doc.txt"].revision, r1);

    // Identical-content convergence from beta with cloud protection upgrades Head & Projection.
    let r2b = hash_bytes(b"r2b").0;
    let e2b = protect_entry(
        Entry {
            path: "doc.txt".into(),
            revision: r2b.clone(),
            manifest: Some(m2.clone()),
            origin: "beta".into(),
            ..Default::default()
        },
        "v2",
    );
    let res = merge(
        &mut state,
        "beta",
        &[Change {
            path: "doc.txt".into(),
            base: r1.clone(),
            manifest: Some(m2.clone()),
        }],
        vec![e2b],
    )
    .unwrap();
    assert!(!res[0].conflict && res[0].protected());
    assert_eq!(state.projected().entries["doc.txt"].revision, r2b);

    // Divergent edit creates conflict copy and preserves winner at original path.
    let m_conf = make_manifest(b"offline beta", 0o644);
    let r_conf = hash_bytes(b"rconf").0;
    let e_conf = protect_entry(
        Entry {
            path: "doc.txt".into(),
            revision: r_conf,
            manifest: Some(m_conf.clone()),
            origin: "beta".into(),
            ..Default::default()
        },
        "vc",
    );
    let res = merge(
        &mut state,
        "beta",
        &[Change {
            path: "doc.txt".into(),
            base: r1.clone(),
            manifest: Some(m_conf),
        }],
        vec![e_conf],
    )
    .unwrap();
    assert!(res[0].conflict && res[0].path.starts_with("doc.txt.conflict-beta-"));
    assert_eq!(state.head.entries["doc.txt"].revision, r2b);

    // Conflicting delete (stale base) MUST NOT destroy current edit.
    let e_del = Entry {
        path: "doc.txt".into(),
        revision: hash_bytes(b"rdel").0,
        origin: "beta".into(),
        ..Default::default()
    };
    let res = merge(
        &mut state,
        "beta",
        &[Change {
            path: "doc.txt".into(),
            base: r1,
            manifest: None,
        }],
        vec![e_del],
    )
    .unwrap();
    assert!(res[0].conflict);
    assert!(state.head.entries["doc.txt"].manifest.is_some());

    // Clean delete followed by concurrent edit preserves edit as conflict copy.
    let e_clean_del = Entry {
        path: "doc.txt".into(),
        revision: hash_bytes(b"rcleandel").0,
        origin: "alpha".into(),
        ..Default::default()
    };
    merge(
        &mut state,
        "alpha",
        &[Change {
            path: "doc.txt".into(),
            base: r2b.clone(),
            manifest: None,
        }],
        vec![e_clean_del],
    )
    .unwrap();
    assert!(state.head.entries["doc.txt"].manifest.is_none());
    assert!(state.projected().entries["doc.txt"].manifest.is_none());

    let m_survive = make_manifest(b"survives delete", 0o644);
    let e_survive = protect_entry(
        Entry {
            path: "doc.txt".into(),
            revision: hash_bytes(b"rsurvive").0,
            manifest: Some(m_survive.clone()),
            origin: "beta".into(),
            ..Default::default()
        },
        "vs",
    );
    let res = merge(
        &mut state,
        "beta",
        &[Change {
            path: "doc.txt".into(),
            base: r2b,
            manifest: Some(m_survive),
        }],
        vec![e_survive],
    )
    .unwrap();
    assert!(res[0].conflict && state.head.entries[&res[0].path].manifest.is_some());

    // Replay check.
    let body = br#"{"id":"op1"}"#;
    let receipt = Receipt {
        body_hash: hash_bytes(body),
        result: res,
    };
    assert!(replay(&receipt, body).is_ok());
    assert!(replay(&receipt, br#"{"id":"op1","extra":1}"#).is_err());

    // Collision checks.
    let mut case_map = BTreeMap::new();
    case_map.insert(
        "Readme.md".into(),
        Entry {
            path: "Readme.md".into(),
            manifest: Some(m1.clone()),
            ..Default::default()
        },
    );
    case_map.insert(
        "readme.md".into(),
        Entry {
            path: "readme.md".into(),
            manifest: Some(m1.clone()),
            ..Default::default()
        },
    );
    assert!(validate_tree(&case_map).is_err());

    let mut norm_map = BTreeMap::new();
    norm_map.insert(
        "cafe\u{0301}.txt".into(),
        Entry {
            path: "cafe\u{0301}.txt".into(),
            manifest: Some(m1.clone()),
            ..Default::default()
        },
    );
    norm_map.insert(
        "caf\u{00e9}.txt".into(),
        Entry {
            path: "caf\u{00e9}.txt".into(),
            manifest: Some(m1.clone()),
            ..Default::default()
        },
    );
    assert!(validate_tree(&norm_map).is_err());

    let mut anc_map = BTreeMap::new();
    anc_map.insert(
        "node".into(),
        Entry {
            path: "node".into(),
            manifest: Some(m1.clone()),
            ..Default::default()
        },
    );
    anc_map.insert(
        "node/child".into(),
        Entry {
            path: "node/child".into(),
            manifest: Some(m1),
            ..Default::default()
        },
    );
    assert!(validate_tree(&anc_map).is_err());
}

struct FakeCoordState {
    secret: String,
    snapshot: Snapshot,
    chunks: HashMap<Digest, Vec<u8>>,
}

impl FakeCoordState {
    fn put_remote(&mut self, path: &str, data: Option<&[u8]>, mode: u32, rev_seed: &str) -> Entry {
        let manifest = data.map(|bytes| {
            if !bytes.is_empty() {
                self.chunks.insert(hash_bytes(bytes), bytes.to_vec());
            }
            make_manifest(bytes, mode)
        });
        let entry = Entry {
            path: path.to_string(),
            revision: hash_bytes(rev_seed.as_bytes()).0,
            manifest,
            origin: "remote".into(),
            ..Default::default()
        };
        self.snapshot.entries.insert(path.to_string(), entry.clone());
        self.snapshot.sequence += 1;
        entry
    }
}

async fn start_fake_coord(secret: String) -> (Arc<Mutex<FakeCoordState>>, String) {
    let state = Arc::new(Mutex::new(FakeCoordState {
        secret,
        snapshot: Snapshot::default(),
        chunks: HashMap::new(),
    }));

    async fn get_snap(State(s): State<Arc<Mutex<FakeCoordState>>>, headers: HeaderMap) -> Response {
        let guard = s.lock().unwrap();
        if !authorized(&headers, &guard.secret) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        Json(guard.snapshot.clone()).into_response()
    }

    async fn post_commit(
        State(s): State<Arc<Mutex<FakeCoordState>>>,
        headers: HeaderMap,
        Json(proposal): Json<Proposal>,
    ) -> Response {
        let mut guard = s.lock().unwrap();
        if !authorized(&headers, &guard.secret) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let mut result = Vec::new();
        for ch in proposal.changes {
            let entry = Entry {
                path: ch.path.clone(),
                revision: hash_bytes(format!("{}:{}", proposal.id, ch.path).as_bytes()).0,
                manifest: ch.manifest,
                origin: "agent".into(),
                ..Default::default()
            };
            guard.snapshot.entries.insert(ch.path, entry.clone());
            result.push(entry);
        }
        guard.snapshot.sequence += 1;
        Json(Receipt {
            body_hash: hash_bytes(proposal.id.as_bytes()),
            result,
        })
        .into_response()
    }

    async fn get_obj(
        State(s): State<Arc<Mutex<FakeCoordState>>>,
        headers: HeaderMap,
        AxumPath((_rev, digest)): AxumPath<(String, String)>,
    ) -> Response {
        let guard = s.lock().unwrap();
        if !authorized(&headers, &guard.secret) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        match guard.chunks.get(&Digest(digest)) {
            Some(bytes) => Response::builder()
                .status(StatusCode::OK)
                .body(Body::from(bytes.clone()))
                .unwrap(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    let router = Router::new()
        .route("/v1/snapshot", get(get_snap))
        .route("/v1/commit", post(post_commit))
        .route("/v1/objects/{revision}/{digest}", get(get_obj))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (state, format!("http://{}", addr))
}

#[tokio::test]
async fn test_agent_settle_unsaved_edit_crash_recovery_and_dir_prune() {
    let dev_secret = "a".repeat(32);
    let peer_secret = "b".repeat(32);
    let (fc, url) = start_fake_coord(dev_secret.clone()).await;

    let base = TempDir::new().unwrap();
    let root = base.path().join("work");
    let state = base.path().join("state");
    fs::create_dir_all(&root).unwrap();

    let mut agent = Agent::open(
        &root,
        &state,
        peer_secret.clone(),
        Client::new(&url, &dev_secret),
        Duration::from_millis(60),
        false,
    )
    .unwrap();

    // 1. Empty file and executable bit round-trip.
    {
        let mut guard = fc.lock().unwrap();
        guard.put_remote("empty.txt", Some(b""), 0o644, "empty-1");
        guard.put_remote("run.sh", Some(b"#!/bin/sh\necho hi\n"), 0o755, "run-1");
    }
    agent.sync_once().await.unwrap();
    assert_eq!(fs::metadata(root.join("empty.txt")).unwrap().len(), 0);
    assert_eq!(
        fs::metadata(root.join("run.sh")).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // 2. Unsaved local edit is never overwritten by remote update.
    fc.lock()
        .unwrap()
        .put_remote("shared.txt", Some(b"base"), 0o644, "shared-1");
    agent.sync_once().await.unwrap();
    fs::write(root.join("shared.txt"), b"unsaved local edit").unwrap();
    fc.lock()
        .unwrap()
        .put_remote("shared.txt", Some(b"remote update"), 0o644, "shared-2");
    agent.sync_once().await.unwrap();
    assert_eq!(
        fs::read(root.join("shared.txt")).unwrap(),
        b"unsaved local edit"
    );

    // 3. Delete nested file prunes empty dir so file can take its place.
    fc.lock()
        .unwrap()
        .put_remote("sub/leaf.txt", Some(b"leaf"), 0o644, "leaf-1");
    agent.sync_once().await.unwrap();
    {
        let mut guard = fc.lock().unwrap();
        guard.put_remote("sub/leaf.txt", None, 0, "leaf-del");
        guard.put_remote("sub", Some(b"now a file"), 0o644, "sub-file");
    }
    agent.sync_once().await.unwrap();
    assert_eq!(fs::read(root.join("sub")).unwrap(), b"now a file");

    // 4. Crash recovery mid-apply.
    let prior = agent.journal.applied["sub"].clone();
    let incoming = fc
        .lock()
        .unwrap()
        .put_remote("sub", Some(b"recovered v2"), 0o644, "sub-file-2");
    let rec_dir = state.join("recovery");
    fs::create_dir_all(&rec_dir).unwrap();
    let rec_id = random_id();
    fs::rename(root.join("sub"), rec_dir.join(&rec_id)).unwrap();
    agent.journal.intent = Some(ApplyIntent {
        incoming,
        prior,
        recovery: rec_id,
    });
    agent.save().unwrap();
    drop(agent);

    let mut reopened = Agent::open(
        &root,
        &state,
        peer_secret,
        Client::new(&url, &dev_secret),
        Duration::from_millis(60),
        false,
    )
    .unwrap();
    reopened.sync_once().await.unwrap();
    assert_eq!(fs::read(root.join("sub")).unwrap(), b"recovered v2");
    assert!(reopened.journal.intent.is_none());
}

#[tokio::test]
async fn test_agent_git_deferral() {
    let dev_secret = "c".repeat(32);
    let peer_secret = "d".repeat(32);
    let (_fc, url) = start_fake_coord(dev_secret.clone()).await;

    let base = TempDir::new().unwrap();
    let root = base.path().join("work");
    fs::create_dir_all(root.join("repo/.git")).unwrap();
    fs::write(root.join("repo/.git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    fs::write(root.join("repo/file.txt"), b"tracked").unwrap();
    fs::write(root.join("ordinary.txt"), b"ok").unwrap();

    let mut agent = Agent::open(
        &root,
        base.path().join("state"),
        peer_secret.clone(),
        Client::new(&url, &dev_secret),
        Duration::from_millis(10),
        false,
    )
    .unwrap();
    let now = Instant::now();
    let _ = agent.scan(now).unwrap();
    let changes = agent.scan(now + Duration::from_millis(20)).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path, "ordinary.txt");
    drop(agent);

    let q_agent = Agent::open(
        &root,
        base.path().join("qstate"),
        peer_secret,
        Client::new(&url, &dev_secret),
        Duration::from_millis(10),
        true,
    )
    .unwrap();

    for rel in [
        "repo/.git/index.lock",
        "repo/.git/MERGE_HEAD",
        "repo/.git/objects/info/alternates",
    ] {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"busy").unwrap();
        assert!(
            q_agent.git_defer_reason("repo").is_some(),
            "expected deferral for {}",
            rel
        );
        fs::remove_file(&p).unwrap();
    }

    fs::create_dir_all(root.join("worktree")).unwrap();
    fs::write(root.join("worktree/.git"), b"gitdir: /elsewhere\n").unwrap();
    assert!(q_agent.git_defer_reason("worktree").is_some());
    assert!(q_agent.git_defer_reason("repo").is_none());
}

struct FakeRetainedStore {
    objects: Mutex<HashMap<String, Vec<u8>>>,
    corrupt: Mutex<HashSet<Digest>>,
}

#[async_trait]
impl RetainedStore for FakeRetainedStore {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion> {
        let v = ObjectVersion {
            version: "v1".into(),
        };
        self.objects
            .lock()
            .unwrap()
            .insert(format!("{}:{}", digest, v.version), data.to_vec());
        Ok(v)
    }

    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>> {
        if self.corrupt.lock().unwrap().contains(digest) {
            bail!("S3 version checksum mismatch");
        }
        self.objects
            .lock()
            .unwrap()
            .get(&format!("{}:{}", digest, version.version))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing"))
    }

    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()> {
        let _ = self.read(digest, version).await?;
        Ok(())
    }
}

#[tokio::test]
async fn test_verify_entry_protection_rejects_corrupt_chunk() {
    let store = Arc::new(FakeRetainedStore {
        objects: Mutex::new(HashMap::new()),
        corrupt: Mutex::new(HashSet::new()),
    });
    let payload = b"important bytes";
    let manifest = make_manifest(payload, 0o644);
    let chunk_ver = store
        .put(&manifest.chunks[0].digest, payload)
        .await
        .unwrap();
    let cat_bytes = serde_json::to_vec(&manifest).unwrap();
    let cat_ver = store.put(&hash_bytes(&cat_bytes), &cat_bytes).await.unwrap();

    let mut cloud = BTreeMap::new();
    cloud.insert(manifest.chunks[0].digest.clone(), chunk_ver);
    let entry = Entry {
        path: "important.bin".into(),
        revision: hash_bytes(b"rev1").0,
        manifest: Some(manifest.clone()),
        cloud,
        cloud_catalog: Some(cat_ver),
        ..Default::default()
    };
    let coord = Coordinator::for_unit_test(Some(store.clone()), true);
    assert!(coord.verify_entry_protection(&entry).await.is_ok());
    store
        .corrupt
        .lock()
        .unwrap()
        .insert(manifest.chunks[0].digest.clone());
    assert!(coord.verify_entry_protection(&entry).await.is_err());
}

#[tokio::test]
async fn test_sqlite_multi_repo_invite_join_and_peer_backed_finder_fetch() {
    use crate::http_util::Device;
    use crate::model::{
        CreateInviteRequest, CreateRepoRequest, InviteToken, JoinRequest, JoinResponse,
    };

    let tmp = TempDir::new().unwrap();
    let admin_secret = "x".repeat(32);
    let peer_secret = "p".repeat(32);

    // Start Computer A's peer HTTP server holding a file in its local CAS.
    let alpha_root = tmp.path().join("alpha");
    fs::create_dir_all(&alpha_root).unwrap();
    let payload = b"hello from computer A over LAN without cloud";
    fs::write(alpha_root.join("readme.txt"), payload).unwrap();

    let alpha_peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let alpha_peer_addr = alpha_peer_listener.local_addr().unwrap();

    // Start SQLite-backed coordinator (no PostgreSQL, no S3!).
    let coord = Coordinator::open_sqlite(
        tmp.path().join("coord.sqlite"),
        tmp.path().join("staging"),
        vec![Device {
            id: "alpha".into(),
            secret: admin_secret.clone(),
            peer: format!("http://{}", alpha_peer_addr),
            write: true,
            principal: "cyberpwn".into(),
            device_name: "Mac A".into(),
            host_id: "host-mac-a".into(),
            role: "admin".into(),
            revoked: false,
            repos: vec![],
        }],
        peer_secret.clone(),
        None,
        false,
        "http://127.0.0.1:0".into(),
    )
    .unwrap();

    let coord_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coord_addr = coord_listener.local_addr().unwrap();
    let coord_url = format!("http://{}", coord_addr);
    let router = coord.clone().router();
    tokio::spawn(async move {
        let _ = axum::serve(coord_listener, router).await;
    });

    // 1. Create a named repository "my-workspace" and generate an mm1:... invite key.
    let admin_client = Client::new(&coord_url, &admin_secret);
    let repo = coord
        .ensure_repo(CreateRepoRequest {
            id: "my-workspace".into(),
            name: "My Workspace".into(),
            min_independent_copies: 1,
        })
        .await
        .unwrap();
    assert_eq!(repo.id, "my-workspace");

    let invite_resp = coord
        .create_invite(
            "my-workspace",
            CreateInviteRequest {
                role: "read".into(),
                ttl_seconds: 3600,
                max_uses: 5,
                advertise_server: coord_url.clone(),
            },
        )
        .await
        .unwrap();
    assert!(invite_resp.key.starts_with("mm1:"));
    let decoded = InviteToken::decode(&invite_resp.key).unwrap();
    assert_eq!(decoded.repo_id, "my-workspace");

    // 2. Computer A's agent syncs alpha_root into "my-workspace".
    let mut agent_a = Agent::open_for_repo(
        "my-workspace",
        &alpha_root,
        tmp.path().join("alpha-state"),
        peer_secret,
        admin_client.clone(),
        Duration::from_millis(10),
        false,
    )
    .unwrap();
    let peer_router = agent_a.peer_router();
    tokio::spawn(async move {
        let _ = axum::serve(alpha_peer_listener, peer_router).await;
    });
    agent_a.sync_once().await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    agent_a.sync_once().await.unwrap();

    // 3. Computer A (same host_id) MUST NOT get /projection because no OTHER host holds a copy.
    assert!(admin_client
        .get_json::<Snapshot>("/v1/repos/my-workspace/projection")
        .await
        .is_err());

    // 4. Computer B (distinct host_id = "host-mac-b") joins using the invite key!
    let join_resp: JoinResponse = Client::new(&decoded.server, "")
        .post_json(
            "/v1/join",
            &JoinRequest {
                invite_code: decoded.invite_code,
                repo_id: decoded.repo_id,
                device_id: "mac-b".into(),
                device_name: "Mac B".into(),
                principal: "friend".into(),
                host_id: "host-mac-b".into(),
                peer_url: String::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(join_resp.role, "read");

    // 5. Computer B CAN browse /projection (placeholders) and download /files/{rev} directly from Computer A!
    let client_b = Client::new(&coord_url, &join_resp.secret);
    let proj: Snapshot = client_b
        .get_json("/v1/repos/my-workspace/projection")
        .await
        .unwrap();
    let entry = proj.entries.get("readme.txt").expect("projected entry");
    let http = reqwest::Client::new();
    let bytes = http
        .get(format!(
            "{}/v1/repos/my-workspace/files/{}",
            coord_url, entry.revision
        ))
        .header("Authorization", format!("Bearer {}", join_resp.secret))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), payload);
}

#[tokio::test]
async fn test_gcs_store_and_multi_retained_store_failover() {
    use crate::gcs::GcsStore;
    use crate::storage::MultiRetainedStore;
    use axum::extract::Query;
    use axum::routing::patch;

    #[derive(Default)]
    struct MockGcs {
        objects: HashMap<String, (String, Vec<u8>, bool)>,
        gen_seq: u64,
    }
    let mock = Arc::new(Mutex::new(MockGcs::default()));

    async fn upload(
        State(m): State<Arc<Mutex<MockGcs>>>,
        Query(q): Query<HashMap<String, String>>,
        body: axum::body::Bytes,
    ) -> Response {
        let mut g = m.lock().unwrap();
        let name = q.get("name").cloned().unwrap_or_default();
        if q.get("ifGenerationMatch").map(|s| s.as_str()) == Some("0") && g.objects.contains_key(&name) {
            return StatusCode::PRECONDITION_FAILED.into_response();
        }
        g.gen_seq += 1;
        let gen_id = g.gen_seq.to_string();
        g.objects.insert(name, (gen_id.clone(), body.to_vec(), false));
        Json(serde_json::json!({ "generation": gen_id, "temporaryHold": false })).into_response()
    }

    async fn get_obj(
        State(m): State<Arc<Mutex<MockGcs>>>,
        AxumPath((_b, name)): AxumPath<(String, String)>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Response {
        let g = m.lock().unwrap();
        let Some((gen_id, data, hold)) = g.objects.get(&name) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if q.get("alt").map(|s| s.as_str()) == Some("media") {
            return Response::builder()
                .status(StatusCode::OK)
                .body(Body::from(data.clone()))
                .unwrap();
        }
        Json(serde_json::json!({ "generation": gen_id, "temporaryHold": hold })).into_response()
    }

    async fn patch_obj(
        State(m): State<Arc<Mutex<MockGcs>>>,
        AxumPath((_b, name)): AxumPath<(String, String)>,
        Json(body): Json<serde_json::Value>,
    ) -> Response {
        let mut g = m.lock().unwrap();
        let Some((gen_id, _data, hold)) = g.objects.get_mut(&name) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if body.get("temporaryHold").and_then(|v| v.as_bool()) == Some(true) {
            *hold = true;
        }
        Json(serde_json::json!({ "generation": gen_id, "temporaryHold": *hold })).into_response()
    }

    let app = Router::new()
        .route("/upload/storage/v1/b/{b}/o", post(upload))
        .route("/storage/v1/b/{b}/o/{name}", get(get_obj))
        .route("/storage/v1/b/{b}/o/{name}", patch(patch_obj))
        .with_state(mock);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let gcs = Arc::new(
        GcsStore::open(&format!("http://{}", addr), "test-bucket", "tok").unwrap(),
    );
    let fake_s3 = Arc::new(FakeRetainedStore {
        objects: Mutex::new(HashMap::new()),
        corrupt: Mutex::new(HashSet::new()),
    });
    let multi = MultiRetainedStore::new(vec![
        ("s3".into(), fake_s3.clone()),
        ("gcs".into(), gcs.clone()),
    ])
    .unwrap();

    let payload = b"multi-cloud verified payload";
    let digest = hash_bytes(payload);
    let ver = multi.put(&digest, payload).await.unwrap();
    assert!(ver.version.contains("s3=") && ver.version.contains("gcs="));
    multi.verify(&digest, &ver).await.unwrap();

    // Even if s3 corrupts, MultiRetainedStore fails over to GCS for reads, while verify fails closed!
    fake_s3.corrupt.lock().unwrap().insert(digest.clone());
    assert_eq!(multi.read(&digest, &ver).await.unwrap(), payload);
    assert!(multi.verify(&digest, &ver).await.is_err());
}

#[tokio::test]
async fn test_disconnected_local_indexing_reconnect_and_materialize_all() {
    use crate::agent::materialize_repo_to_dir;
    use crate::http_util::Device;
    use crate::model::{CreateRepoRequest, RepoAvailability};

    let tmp = TempDir::new().unwrap();
    let admin_secret = "m".repeat(32);
    let peer_secret = "n".repeat(32);

    let alpha_root = tmp.path().join("alpha");
    fs::create_dir_all(&alpha_root).unwrap();

    let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = peer_listener.local_addr().unwrap();

    let coord = Coordinator::open_sqlite(
        tmp.path().join("coord.sqlite"),
        tmp.path().join("staging"),
        vec![Device {
            id: "alpha".into(),
            secret: admin_secret.clone(),
            peer: format!("http://{}", peer_addr),
            write: true,
            principal: "owner".into(),
            device_name: "Mac A".into(),
            host_id: "host-a".into(),
            role: "admin".into(),
            revoked: false,
            repos: vec![],
        }],
        peer_secret.clone(),
        None,
        false,
        "http://127.0.0.1:0".into(),
    )
    .unwrap();
    coord
        .ensure_repo(CreateRepoRequest {
            id: "demo".into(),
            name: "Demo".into(),
            min_independent_copies: 1,
        })
        .await
        .unwrap();

    let coord_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coord_url = format!("http://{}", coord_listener.local_addr().unwrap());
    let router = coord.clone().router();
    tokio::spawn(async move {
        let _ = axum::serve(coord_listener, router).await;
    });

    let client = Client::new(&coord_url, &admin_secret);
    let mut agent = Agent::open_for_repo(
        "demo",
        &alpha_root,
        tmp.path().join("alpha-state"),
        peer_secret.clone(),
        client.clone(),
        Duration::from_millis(10),
        false,
    )
    .unwrap();
    let peer_router = agent.peer_router();
    tokio::spawn(async move {
        let _ = axum::serve(peer_listener, peer_router).await;
    });

    // Disconnect BEFORE writing file: local indexer captures into outbox, zero network calls!
    agent.set_disconnected(true);
    fs::write(alpha_root.join("offline.txt"), b"indexed while disconnected").unwrap();
    let _ = agent.index_local_only().unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let queued = agent.index_local_only().unwrap();
    assert_eq!(queued, 1);

    // Coordinator must NOT have seen offline.txt yet, and peer chunk endpoint returns 503.
    let snap: Snapshot = client.get_json("/v1/repos/demo/snapshot").await.unwrap();
    assert!(snap.entries.is_empty());
    let d = hash_bytes(b"indexed while disconnected");
    let peer_resp = reqwest::Client::new()
        .get(format!("http://{}/v1/chunks/{}", peer_addr, d))
        .header("Authorization", format!("Bearer {}", peer_secret))
        .send()
        .await
        .unwrap();
    assert_eq!(peer_resp.status().as_u16(), 503);

    // Reconnect: sync_once immediately publishes the pre-indexed outbox!
    agent.set_disconnected(false);
    agent.sync_once().await.unwrap();
    let snap: Snapshot = client.get_json("/v1/repos/demo/snapshot").await.unwrap();
    assert!(snap.entries.contains_key("offline.txt"));

    // Availability endpoint reports alpha holds the revision.
    let avail: RepoAvailability = client
        .get_json("/v1/repos/demo/availability")
        .await
        .unwrap();
    assert_eq!(avail.items.len(), 1);
    assert_eq!(avail.items[0].peers, vec!["alpha"]);

    // Materialize all files to a fresh folder (used by Destroy -> Materialize & Remove Connection).
    let dest = tmp.path().join("materialized");
    let report = materialize_repo_to_dir(
        "demo",
        &client,
        &LocalStore::new(tmp.path().join("mat-chunks")),
        &tmp.path().join("mat-stage"),
        &dest,
    )
    .await
    .unwrap();
    assert_eq!(report.downloaded, 1);
    assert!(report.unavailable.is_empty());
    assert_eq!(
        fs::read(dest.join("offline.txt")).unwrap(),
        b"indexed while disconnected"
    );
}

#[tokio::test]
async fn test_coordinator_client_and_extended_management_apis() {
    use crate::api::CoordinatorClient;
    use crate::http_util::{ApiError, Device};
    use crate::model::{CreateInviteRequest, CreateRepoRequest, UpdateRepoRequest};
    use crate::store::ChunkStore;

    let tmp = TempDir::new().unwrap();
    let admin_secret = "a".repeat(32);
    let peer_secret = "p".repeat(32);
    let coord = Coordinator::open_sqlite(
        tmp.path().join("coord.sqlite"),
        tmp.path().join("staging"),
        vec![Device {
            id: "admin".into(),
            secret: admin_secret.clone(),
            peer: String::new(),
            write: true,
            principal: "owner".into(),
            device_name: "Studio".into(),
            host_id: "host-admin".into(),
            role: "admin".into(),
            revoked: false,
            repos: vec![],
        }],
        peer_secret,
        None,
        false,
        "http://127.0.0.1:8100".into(),
    )
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = coord.clone().router();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base_url = format!("http://{}", addr);

    // Unauthenticated health endpoint works and reports protocol version + repo count.
    let anon = CoordinatorClient::new(&base_url, "");
    let health = anon.health().await.unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.protocol_version, 1);
    assert_eq!(health.repo_count, 1);
    assert!(!health.cloud_configured);

    // Authenticated repo CRUD + floor enforcement.
    let api = CoordinatorClient::new(&base_url, &admin_secret);
    let created = api
        .create_repo(&CreateRepoRequest {
            id: "assets".into(),
            name: "Design Assets".into(),
            min_independent_copies: 2,
        })
        .await
        .unwrap();
    assert_eq!(created.id, "assets");
    assert_eq!(created.min_independent_copies, 2);

    let fetched = api.get_repo("assets").await.unwrap();
    assert_eq!(fetched.name, "Design Assets");

    let updated = api
        .update_repo(
            "assets",
            &UpdateRepoRequest {
                name: Some("Brand Assets".into()),
                min_independent_copies: Some(0), // Must clamp to safety floor >= 1.
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name, "Brand Assets");
    assert_eq!(updated.min_independent_copies, 1);

    // Invite lifecycle: create -> list -> revoke -> verify gone.
    let invite = api
        .repo("assets")
        .create_invite(&CreateInviteRequest {
            role: "read".into(),
            ttl_seconds: 3600,
            max_uses: 5,
            advertise_server: base_url.clone(),
        })
        .await
        .unwrap();
    let active = api.repo("assets").list_invites().await.unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].code, invite.invite.code);

    api.repo("assets")
        .revoke_invite(&invite.invite.code)
        .await
        .unwrap();
    assert!(api.repo("assets").list_invites().await.unwrap().is_empty());

    // Revoking again yields structured ApiError with 404 status.
    let err = api
        .repo("assets")
        .revoke_invite(&invite.invite.code)
        .await
        .unwrap_err();
    let api_err = err.downcast_ref::<ApiError>().expect("ApiError");
    assert!(api_err.is_not_found());

    // History endpoint returns empty history cleanly before commits.
    let hist = api.repo("assets").history(None).await.unwrap();
    assert_eq!(hist.repo_id, "assets");
    assert!(hist.entries.is_empty());

    // ChunkStore trait check.
    let store = LocalStore::new(tmp.path().join("chunks"));
    let d = store.write(b"hello chunk").unwrap();
    assert!(ChunkStore::contains(&store, &d));
    assert_eq!(ChunkStore::read(&store, &d).unwrap(), b"hello chunk");
}
