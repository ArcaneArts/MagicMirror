use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use mirror_core::agent::{materialize_for_repo, Agent};
use mirror_core::api::CoordinatorClient;
use mirror_core::coordinator::{Coordinator, DEFAULT_REPO_ID};
use mirror_core::discovery::{run_beacon, scan_lan};
use mirror_core::gcs::{gcs_eligible_for_external_placement, GcsStore, DEFAULT_GCS_ENDPOINT};
use mirror_core::http_util::{
    detect_lan_ip, local_host_id, valid_endpoint_url, valid_loopback_url, Client, Device,
};
use mirror_core::model::{
    CreateInviteRequest, CreateRepoRequest, Digest, InviteToken, JoinRequest,
};
use mirror_core::s3::{s3_eligible_for_external_placement, S3Store};
use mirror_core::storage::MultiRetainedStore;
use mirror_core::store::{sync_directory, LocalStore, RetainedStore};
use std::fs;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Parser)]
#[command(name = "mirror", about = "Magic Mirror distributed file synchronizer")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Coordinator {
        #[arg(long, default_value = "127.0.0.1:8100")]
        listen: String,
        #[arg(long)]
        devices: Option<PathBuf>,
        #[arg(long, help = "SQLite DB path (alternative to MIRROR_POSTGRES_DSN)")]
        db: Option<PathBuf>,
        #[arg(long, default_value = "", help = "URL advertised in generated mm1: invite keys")]
        advertise: String,
        #[arg(long = "allow-lan", default_value_t = false)]
        allow_lan: bool,
        #[arg(long, default_value = "")]
        s3: String,
        #[arg(long, default_value = "")]
        bucket: String,
        #[arg(long = "s3-external", default_value_t = false)]
        s3_external: bool,
        #[arg(long = "gcs-bucket", default_value = "")]
        gcs_bucket: String,
        #[arg(long = "gcs-endpoint", default_value = "")]
        gcs_endpoint: String,
        #[arg(long = "gcs-external", default_value_t = false)]
        gcs_external: bool,
    },
    Agent {
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        state: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8101")]
        listen: String,
        #[arg(long = "allow-lan", default_value_t = false)]
        allow_lan: bool,
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = "2s")]
        quiet: String,
        #[arg(long = "quiesced-git", default_value_t = false)]
        quiesced_git: bool,
    },
    #[command(name = "s3-init")]
    S3Init {
        #[arg(long)]
        s3: String,
        #[arg(long)]
        bucket: String,
    },
    Status {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
    },
    Protect {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = "")]
        revision: String,
    },
    Fetch {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        state: PathBuf,
    },
    Repo {
        #[command(subcommand)]
        action: RepoCommands,
    },
    Invite {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
        #[arg(long, default_value = "read")]
        role: String,
        #[arg(long, default_value_t = 86400)]
        ttl: i64,
        #[arg(long, default_value_t = 10)]
        max_uses: u32,
        #[arg(long, default_value = "")]
        advertise: String,
    },
    Join {
        #[arg(long)]
        key: String,
        #[arg(long = "device-id")]
        device_id: String,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "member")]
        principal: String,
        #[arg(long, default_value = "")]
        peer: String,
    },
    Members {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
    },
    Activity {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
    },
    Discover {
        #[arg(long, default_value_t = 3)]
        timeout: u64,
    },
    Health {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
    },
    Invites {
        #[command(subcommand)]
        action: InviteCommands,
    },
}

#[derive(Subcommand)]
enum InviteCommands {
    List {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
    },
    Revoke {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = DEFAULT_REPO_ID)]
        repo: String,
        #[arg(long)]
        code: String,
    },
}

#[derive(Subcommand)]
enum RepoCommands {
    List {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
    },
    Create {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long = "min-copies", default_value_t = 1)]
        min_copies: u32,
    },
}

#[cfg(feature = "mirrorqa")]
fn simulated_external(endpoint: &str) -> bool {
    std::env::var("MIRROR_SIMULATED_TOPOLOGY").ok().as_deref() == Some("1")
        && valid_loopback_url(endpoint)
}

#[cfg(not(feature = "mirrorqa"))]
fn simulated_external(_endpoint: &str) -> bool {
    false
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(false)
        .init();
    if let Err(err) = run().await {
        tracing::error!(error = %err, "magic mirror");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Coordinator {
            listen,
            devices,
            db,
            advertise,
            allow_lan,
            s3,
            bucket,
            s3_external,
            gcs_bucket,
            gcs_endpoint,
            gcs_external,
        } => {
            let device_list: Vec<Device> = match devices {
                Some(path) => serde_json::from_slice(&fs::read(&path)?)?,
                None => Vec::new(),
            };
            let mut cloud_backends: Vec<(String, Arc<dyn RetainedStore>)> = Vec::new();
            let mut independent = false;
            if !s3.is_empty() {
                cloud_backends.push(("s3".into(), Arc::new(open_s3(&s3, &bucket)?)));
                if s3_external && s3_eligible_for_external_placement(&s3) {
                    independent = true;
                }
                if simulated_external(&s3) {
                    independent = true;
                    tracing::warn!("QA build: external placement is simulated on the same host");
                }
            }
            if !gcs_bucket.is_empty() {
                let gcs_ep = if gcs_endpoint.is_empty() {
                    DEFAULT_GCS_ENDPOINT.to_string()
                } else {
                    gcs_endpoint.clone()
                };
                let token = std::env::var("MIRROR_GCS_TOKEN").unwrap_or_default();
                cloud_backends.push(("gcs".into(), Arc::new(GcsStore::open(&gcs_ep, &gcs_bucket, &token)?)));
                if gcs_external && gcs_eligible_for_external_placement(&gcs_ep) {
                    independent = true;
                }
                if simulated_external(&gcs_ep) {
                    independent = true;
                    tracing::warn!("QA build: GCS external placement is simulated on the same host");
                }
            }
            let cloud: Option<Arc<dyn RetainedStore>> = match cloud_backends.len() {
                0 => None,
                1 => Some(cloud_backends.into_iter().next().unwrap().1),
                _ => Some(Arc::new(MultiRetainedStore::new(cloud_backends)?)),
            };
            let peer_secret = std::env::var("MIRROR_PEER_SECRET").unwrap_or_default();
            let coordinator = if let Some(sqlite_path) = db {
                let staging = sqlite_path
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join("staging-chunks");
                let port = listen
                    .rsplit(':')
                    .next()
                    .and_then(|p| p.parse::<u16>().ok())
                    .unwrap_or(8100);
                let adv = if advertise.is_empty() {
                    match detect_lan_ip() {
                        Some(ip) if allow_lan => format!("http://{}:{}", ip, port),
                        _ => format!("http://127.0.0.1:{}", port),
                    }
                } else {
                    advertise
                };
                Coordinator::open_sqlite(
                    sqlite_path,
                    staging,
                    device_list,
                    peer_secret,
                    cloud,
                    independent,
                    adv,
                )?
            } else {
                let dsn = required_env("MIRROR_POSTGRES_DSN")?;
                Coordinator::open(&dsn, device_list, peer_secret, cloud, independent).await?
            };
            let adv_for_beacon = coordinator.advertise_url.clone();
            let beacon_worker: Option<WorkerFn> = if allow_lan {
                Some(Box::new(move |rx| {
                    Box::pin(async move {
                        run_beacon(
                            local_host_id(),
                            adv_for_beacon,
                            || vec![DEFAULT_REPO_ID.to_string()],
                            rx,
                        )
                        .await;
                        Ok(())
                    })
                }))
            } else {
                None
            };
            serve(&listen, allow_lan, coordinator.router(), beacon_worker).await
        }
        Commands::Agent {
            repo,
            root,
            state,
            listen,
            allow_lan,
            server,
            quiet,
            quiesced_git,
        } => {
            let quiet_duration = parse_duration(&quiet)?;
            let peer_secret = std::env::var("MIRROR_PEER_SECRET").unwrap_or_default();
            let device_secret = std::env::var("MIRROR_DEVICE_SECRET").unwrap_or_default();
            let mut agent = Agent::open_for_repo(
                &repo,
                &root,
                &state,
                peer_secret,
                Client::new(&server, device_secret),
                quiet_duration,
                quiesced_git,
            )?;
            let router = agent.peer_router();
            serve(
                &listen,
                allow_lan,
                router,
                Some(Box::new(move |rx| {
                    Box::pin(async move { agent.run(rx, Duration::from_millis(250)).await })
                })),
            )
            .await
        }
        Commands::S3Init { s3, bucket } => {
            let store = open_s3(&s3, &bucket)?;
            tokio::time::timeout(Duration::from_secs(10), store.initialize()).await??;
            Ok(())
        }
        Commands::Status { server, repo } => {
            let api = build_api_client(&server)?;
            let snapshot = api.repo(&repo).snapshot().await?;
            println!("{}", serde_json::to_string(&snapshot)?);
            Ok(())
        }
        Commands::Protect {
            server,
            repo,
            path,
            revision,
        } => {
            let api = build_api_client(&server)?;
            if !revision.is_empty() {
                return show_protection(&api, &repo, &revision).await;
            }
            let snapshot = api.repo(&repo).snapshot().await?;
            let Some(entry) = snapshot.entries.get(&path) else {
                bail!("no current file at that path");
            };
            if entry.manifest.is_none() {
                bail!("no current file at that path");
            }
            show_protection(&api, &repo, &entry.revision).await
        }
        Commands::Fetch {
            server,
            repo,
            path,
            out,
            state,
        } => {
            let api = build_api_client(&server)?;
            let snapshot = api.repo(&repo).snapshot().await?;
            let Some(entry) = snapshot.entries.get(&path) else {
                bail!("no current file at that path");
            };
            let Some(manifest) = &entry.manifest else {
                bail!("no current file at that path");
            };
            fs::create_dir_all(&state)?;
            let _ = fs::set_permissions(&state, fs::Permissions::from_mode(0o700));
            let mut file = materialize_for_repo(
                &repo,
                api.raw(),
                &LocalStore::new(state.join("chunks")),
                &state,
                entry,
            )
            .await?;
            copy_new(file.as_file_mut(), &out, manifest.mode)
        }
        Commands::Repo { action } => match action {
            RepoCommands::List { server } => {
                let api = build_api_client(&server)?;
                let repos = api.list_repos().await?;
                println!("{}", serde_json::to_string_pretty(&repos)?);
                Ok(())
            }
            RepoCommands::Create {
                server,
                id,
                name,
                min_copies,
            } => {
                let api = build_api_client(&server)?;
                let created = api
                    .create_repo(&CreateRepoRequest {
                        id,
                        name,
                        min_independent_copies: min_copies.max(1),
                    })
                    .await?;
                println!("{}", serde_json::to_string_pretty(&created)?);
                Ok(())
            }
        },
        Commands::Invite {
            server,
            repo,
            role,
            ttl,
            max_uses,
            advertise,
        } => {
            let api = build_api_client(&server)?;
            let resp = api
                .repo(&repo)
                .create_invite(&CreateInviteRequest {
                    role,
                    ttl_seconds: ttl,
                    max_uses,
                    advertise_server: advertise,
                })
                .await?;
            println!("{}", resp.key);
            Ok(())
        }
        Commands::Join {
            key,
            device_id,
            name,
            principal,
            peer,
        } => {
            let token = InviteToken::decode(&key)?;
            let resp = CoordinatorClient::new_pinned(&token.server, "", &token.cert_fingerprint)?
                .join(&JoinRequest {
                    invite_code: token.invite_code,
                    repo_id: token.repo_id,
                    device_id,
                    device_name: name,
                    principal,
                    host_id: local_host_id(),
                    peer_url: peer,
                })
                .await?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
            Ok(())
        }
        Commands::Members { server, repo } => {
            let api = build_api_client(&server)?;
            let members = api.repo(&repo).list_members().await?;
            println!("{}", serde_json::to_string_pretty(&members)?);
            Ok(())
        }
        Commands::Activity { server, repo } => {
            let api = build_api_client(&server)?;
            let activity = api.repo(&repo).activity().await?;
            println!("{}", serde_json::to_string_pretty(&activity)?);
            Ok(())
        }
        Commands::Discover { timeout } => {
            let peers = scan_lan(Duration::from_secs(timeout.max(1))).await?;
            println!("{}", serde_json::to_string_pretty(&peers)?);
            Ok(())
        }
        Commands::Health { server } => {
            if !valid_endpoint_url(&server) {
                bail!("invalid coordinator URL");
            }
            let health = CoordinatorClient::new(&server, "").health().await?;
            println!("{}", serde_json::to_string_pretty(&health)?);
            Ok(())
        }
        Commands::Invites { action } => match action {
            InviteCommands::List { server, repo } => {
                let api = build_api_client(&server)?;
                let invites = api.repo(&repo).list_invites().await?;
                println!("{}", serde_json::to_string_pretty(&invites)?);
                Ok(())
            }
            InviteCommands::Revoke { server, repo, code } => {
                let api = build_api_client(&server)?;
                api.repo(&repo).revoke_invite(&code).await?;
                println!("revoked {}", code);
                Ok(())
            }
        },
    }
}

fn build_api_client(server: &str) -> Result<CoordinatorClient> {
    if !valid_endpoint_url(server) {
        bail!("invalid coordinator URL");
    }
    Ok(CoordinatorClient::new(
        server,
        std::env::var("MIRROR_DEVICE_SECRET").unwrap_or_default(),
    ))
}

async fn show_protection(api: &CoordinatorClient, repo: &str, revision: &str) -> Result<()> {
    if !Digest(revision.to_string()).valid() {
        bail!("invalid revision");
    }
    let entry = api.repo(repo).verify_protection(revision).await?;
    println!("{}", serde_json::to_string(&entry)?);
    Ok(())
}

fn copy_new(source: &mut fs::File, output: &Path, mode: u32) -> Result<()> {
    source.seek(SeekFrom::Start(0))?;
    let parent = output.parent().unwrap_or(Path::new("."));
    let mut temp = tempfile::Builder::new()
        .prefix(".mirror-fetch-")
        .tempfile_in(parent)?;
    std::io::copy(source, temp.as_file_mut())?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode))?;
    temp.as_file().sync_all()?;
    let temp_path = temp.into_temp_path();
    fs::hard_link(&temp_path, output)?;
    drop(temp_path);
    sync_directory(parent)
}

fn open_s3(endpoint: &str, bucket: &str) -> Result<S3Store> {
    S3Store::open(
        endpoint,
        bucket,
        &std::env::var("MIRROR_S3_ACCESS_KEY").unwrap_or_default(),
        &std::env::var("MIRROR_S3_SECRET_KEY").unwrap_or_default(),
    )
}

fn required_env(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(val) if !val.is_empty() => Ok(val),
        _ => bail!("{} is required", name),
    }
}

fn parse_duration(raw: &str) -> Result<Duration> {
    if let Some(ms) = raw.strip_suffix("ms") {
        return Ok(Duration::from_millis(ms.parse()?));
    }
    if let Some(s) = raw.strip_suffix('s') {
        let secs: f64 = s.parse()?;
        return Ok(Duration::from_secs_f64(secs));
    }
    if let Some(m) = raw.strip_suffix('m') {
        let mins: f64 = m.parse()?;
        return Ok(Duration::from_secs_f64(mins * 60.0));
    }
    bail!("unsupported duration format: {}", raw)
}

type WorkerFn = Box<
    dyn FnOnce(
            watch::Receiver<bool>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send,
>;

async fn serve(
    address: &str,
    allow_lan: bool,
    router: axum::Router,
    worker: Option<WorkerFn>,
) -> Result<()> {
    if !allow_lan && !valid_loopback_url(&format!("http://{}", address)) {
        bail!("loopback address required unless --allow-lan is set");
    }
    let listener = TcpListener::bind(address).await?;
    let local_addr = listener.local_addr()?;
    tracing::info!(address = %local_addr, "listening");

    let (tx, rx) = watch::channel(false);
    let mut worker_handle = worker.map(|w| tokio::spawn(w(rx.clone())));
    let mut server_rx = rx.clone();
    let server_future = std::future::IntoFuture::into_future(
        axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = server_rx.changed().await;
        }),
    );

    let signal_fut = async {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("sigterm handler");
            tokio::select! {
                _ = ctrl_c => {}
                _ = sigterm.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = ctrl_c.await;
        }
    };

    tokio::pin!(server_future);
    tokio::pin!(signal_fut);

    let mut outcome: Result<()> = Ok(());
    if let Some(handle) = worker_handle.as_mut() {
        tokio::select! {
            _ = &mut signal_fut => {}
            res = &mut server_future => {
                if let Err(e) = res { outcome = Err(e.into()); }
            }
            res = handle => {
                match res {
                    Ok(Err(e)) => outcome = Err(e),
                    Err(e) => outcome = Err(e.into()),
                    Ok(Ok(())) => {}
                }
            }
        }
    } else {
        tokio::select! {
            _ = &mut signal_fut => {}
            res = &mut server_future => {
                if let Err(e) = res { outcome = Err(e.into()); }
            }
        }
    }
    let _ = tx.send(true);
    if let Some(handle) = worker_handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    }
    outcome
}
