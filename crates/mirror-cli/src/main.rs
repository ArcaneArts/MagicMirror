use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use mirror_core::agent::{materialize, Agent};
use mirror_core::coordinator::Coordinator;
use mirror_core::http_util::{valid_loopback_url, Client, Device};
use mirror_core::model::{Digest, Entry, Snapshot};
use mirror_core::s3::{s3_eligible_for_external_placement, S3Store};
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
        devices: PathBuf,
        #[arg(long, default_value = "")]
        s3: String,
        #[arg(long, default_value = "")]
        bucket: String,
        #[arg(long = "s3-external", default_value_t = false)]
        s3_external: bool,
    },
    Agent {
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        state: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8101")]
        listen: String,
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
    },
    Protect {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = "")]
        revision: String,
    },
    Fetch {
        #[arg(long, default_value = "http://127.0.0.1:8100")]
        server: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        state: PathBuf,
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
            s3,
            bucket,
            s3_external,
        } => {
            let data = fs::read(&devices)?;
            let devices: Vec<Device> = serde_json::from_slice(&data)?;
            let cloud: Option<Arc<dyn RetainedStore>> = if !s3.is_empty() {
                Some(Arc::new(open_s3(&s3, &bucket)?))
            } else {
                None
            };
            let mut independent = s3_external && s3_eligible_for_external_placement(&s3);
            if simulated_external(&s3) {
                independent = true;
                tracing::warn!("QA build: external placement is simulated on the same host");
            }
            let dsn = required_env("MIRROR_POSTGRES_DSN")?;
            let peer_secret = std::env::var("MIRROR_PEER_SECRET").unwrap_or_default();
            let coordinator =
                Coordinator::open(&dsn, devices, peer_secret, cloud, independent).await?;
            serve(&listen, coordinator.router(), None).await
        }
        Commands::Agent {
            root,
            state,
            listen,
            server,
            quiet,
            quiesced_git,
        } => {
            let quiet_duration = parse_duration(&quiet)?;
            let peer_secret = std::env::var("MIRROR_PEER_SECRET").unwrap_or_default();
            let device_secret = std::env::var("MIRROR_DEVICE_SECRET").unwrap_or_default();
            let mut agent = Agent::open(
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
        Commands::Status { server } => {
            let client = build_client(&server)?;
            let snapshot: Snapshot = client.get_json("/v1/snapshot").await?;
            println!("{}", serde_json::to_string(&snapshot)?);
            Ok(())
        }
        Commands::Protect {
            server,
            path,
            revision,
        } => {
            let client = build_client(&server)?;
            if !revision.is_empty() {
                return show_protection(&client, &revision).await;
            }
            let snapshot: Snapshot = client.get_json("/v1/snapshot").await?;
            let Some(entry) = snapshot.entries.get(&path) else {
                bail!("no current file at that path");
            };
            if entry.manifest.is_none() {
                bail!("no current file at that path");
            }
            show_protection(&client, &entry.revision).await
        }
        Commands::Fetch {
            server,
            path,
            out,
            state,
        } => {
            let client = build_client(&server)?;
            let snapshot: Snapshot = client.get_json("/v1/snapshot").await?;
            let Some(entry) = snapshot.entries.get(&path) else {
                bail!("no current file at that path");
            };
            let Some(manifest) = &entry.manifest else {
                bail!("no current file at that path");
            };
            fs::create_dir_all(&state)?;
            let _ = fs::set_permissions(&state, fs::Permissions::from_mode(0o700));
            let mut file = materialize(
                &client,
                &LocalStore::new(state.join("chunks")),
                &state,
                entry,
            )
            .await?;
            copy_new(file.as_file_mut(), &out, manifest.mode)
        }
    }
}

fn build_client(server: &str) -> Result<Client> {
    if !valid_loopback_url(server) {
        bail!("coordinator must be on numeric loopback");
    }
    Ok(Client::new(
        server,
        std::env::var("MIRROR_DEVICE_SECRET").unwrap_or_default(),
    ))
}

async fn show_protection(client: &Client, revision: &str) -> Result<()> {
    if !Digest(revision.to_string()).valid() {
        bail!("invalid revision");
    }
    let entry: Entry = client
        .get_json(&format!("/v1/protection/{}", revision))
        .await?;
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

async fn serve(address: &str, router: axum::Router, worker: Option<WorkerFn>) -> Result<()> {
    if !valid_loopback_url(&format!("http://{}", address)) {
        bail!("v1 can only bind a numeric loopback address");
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
