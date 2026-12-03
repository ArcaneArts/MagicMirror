use super::types::ClusterState;
use crate::http_util::Device;
use anyhow::Result;
use rusqlite::Connection as SqliteConnection;
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::Mutex as AsyncMutex;
use tokio_postgres::NoTls;

pub(crate) enum CoordinatorDb {
    Postgres(Arc<AsyncMutex<tokio_postgres::Client>>),
    Sqlite(Arc<StdMutex<SqliteConnection>>),
}

impl CoordinatorDb {
    pub(crate) async fn open_postgres(
        dsn: &str,
        initial_devices: BTreeMap<String, Device>,
    ) -> Result<Self> {
        let config = tokio_postgres::Config::from_str(dsn)?;
        let (client, connection) = config.connect(NoTls).await?;
        tokio::spawn(async move {
            if let Err(err) = connection.await {
                tracing::error!(error = %err, "postgres connection error");
            }
        });

        client
            .batch_execute(
                r#"
                CREATE TABLE IF NOT EXISTS mirror_cluster (
                    singleton boolean PRIMARY KEY CHECK(singleton),
                    state jsonb NOT NULL
                );
                "#,
            )
            .await?;

        let existing: Option<String> = client
            .query_opt("SELECT state::text FROM mirror_cluster WHERE singleton", &[])
            .await?
            .map(|r| r.get(0));

        let mut cluster: ClusterState = match existing {
            Some(raw) => serde_json::from_str(&raw)?,
            None => ClusterState::default(),
        };
        cluster.ensure_default_repo();
        for (id, dev) in initial_devices {
            cluster.devices.entry(id).or_insert(dev);
        }
        let encoded = serde_json::to_string(&cluster)?;
        client
            .execute(
                "INSERT INTO mirror_cluster VALUES (true, $1::text::jsonb) ON CONFLICT (singleton) DO UPDATE SET state = EXCLUDED.state",
                &[&encoded],
            )
            .await?;

        Ok(Self::Postgres(Arc::new(AsyncMutex::new(client))))
    }

    pub(crate) fn open_sqlite(
        db_path: &Path,
        initial_devices: BTreeMap<String, Device>,
    ) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = SqliteConnection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS mirror_cluster (id INTEGER PRIMARY KEY CHECK (id=1), state BLOB NOT NULL);",
        )?;
        let existing: Option<Vec<u8>> = conn
            .query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                r.get(0)
            })
            .ok();
        let mut cluster: ClusterState = match existing {
            Some(raw) => serde_json::from_slice(&raw)?,
            None => ClusterState::default(),
        };
        cluster.ensure_default_repo();
        for (id, dev) in initial_devices {
            cluster.devices.entry(id).or_insert(dev);
        }
        let encoded = serde_json::to_vec(&cluster)?;
        conn.execute(
            "INSERT INTO mirror_cluster VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET state = excluded.state",
            rusqlite::params![encoded],
        )?;

        Ok(Self::Sqlite(Arc::new(StdMutex::new(conn))))
    }

    pub(crate) async fn read_cluster(&self) -> Result<ClusterState> {
        match self {
            Self::Postgres(db) => {
                let client = db.lock().await;
                let row = client
                    .query_one(
                        "SELECT state::text FROM mirror_cluster WHERE singleton",
                        &[],
                    )
                    .await?;
                let raw: String = row.get(0);
                Ok(serde_json::from_str(&raw)?)
            }
            Self::Sqlite(db) => {
                let conn = db.lock().unwrap();
                let raw: Vec<u8> =
                    conn.query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                        r.get(0)
                    })?;
                Ok(serde_json::from_slice(&raw)?)
            }
        }
    }

    pub(crate) async fn mutate_cluster<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut ClusterState) -> Result<R>,
    {
        match self {
            Self::Postgres(db) => {
                let mut client = db.lock().await;
                let tx = client.transaction().await?;
                let row = tx
                    .query_one(
                        "SELECT state::text FROM mirror_cluster WHERE singleton FOR UPDATE",
                        &[],
                    )
                    .await?;
                let raw: String = row.get(0);
                let mut cluster: ClusterState = serde_json::from_str(&raw)?;
                let out = f(&mut cluster)?;
                let encoded = serde_json::to_string(&cluster)?;
                tx.execute(
                    "UPDATE mirror_cluster SET state=$1::text::jsonb WHERE singleton",
                    &[&encoded],
                )
                .await?;
                tx.commit().await?;
                Ok(out)
            }
            Self::Sqlite(db) => {
                let mut conn = db.lock().unwrap();
                let tx = conn.transaction()?;
                let raw: Vec<u8> =
                    tx.query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                        r.get(0)
                    })?;
                let mut cluster: ClusterState = serde_json::from_slice(&raw)?;
                let out = f(&mut cluster)?;
                let encoded = serde_json::to_vec(&cluster)?;
                tx.execute(
                    "UPDATE mirror_cluster SET state=?1 WHERE id=1",
                    rusqlite::params![encoded],
                )?;
                tx.commit()?;
                Ok(out)
            }
        }
    }
}
