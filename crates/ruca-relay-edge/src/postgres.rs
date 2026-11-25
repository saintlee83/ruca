//! A director may share its host-to-cell route table with other directors.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    fs::File,
    io::Read,
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::timeout};
use tokio_postgres::{Client, Config, NoTls};
use uuid::Uuid;
use zeroize::Zeroizing;

const DEADLINE: Duration = Duration::from_secs(6);
const ROUTE: &str =
    "SELECT owner_id,cell_origin FROM ruca_relay.placements WHERE director=$1 AND host=$2";
const PLACE: &str = "INSERT INTO ruca_relay.placements(director,host,owner_id,cell_origin) VALUES ($1,$2,$3,$4) ON CONFLICT (director,host) DO NOTHING";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    cluster_id: Uuid,
    #[serde(default = "loopback")]
    host: IpAddr,
    port: u16,
    database: String,
    user: String,
    password: Option<String>,
}
fn loopback() -> IpAddr {
    Ipv4Addr::LOCALHOST.into()
}

pub(super) struct Routes {
    pub(super) cluster_id: Uuid,
    origin: String,
    config: Config,
    client: Mutex<Option<Arc<Client>>>,
}
impl Routes {
    pub(super) fn load(path: &Path, origin: &str) -> Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= 16 * 1024,
            "Expected a small PostgreSQL configuration file"
        );
        let mut raw = Zeroizing::new(Vec::new());
        file.take(16 * 1024 + 1).read_to_end(&mut raw)?;
        ensure!(
            raw.len() <= 16 * 1024,
            "PostgreSQL configuration is too large"
        );
        let settings: Settings =
            serde_json::from_slice(&raw).context("Invalid director database settings")?;
        ensure!(
            settings.host.is_loopback() && settings.port > 0,
            "Use a loopback PostgreSQL listener or a local authenticated database proxy"
        );
        ensure!(
            !settings.cluster_id.is_nil()
                && !settings.database.is_empty()
                && !settings.user.is_empty(),
            "Missing database identity"
        );
        let mut config = Config::new();
        config
            .host(settings.host.to_string())
            .ssl_mode(tokio_postgres::config::SslMode::Disable)
            .port(settings.port)
            .dbname(&settings.database)
            .user(&settings.user)
            .application_name("ruca-relay-director")
            .connect_timeout(Duration::from_secs(4))
            .options("-c statement_timeout=4500 -c lock_timeout=3500");
        if let Some(secret) = settings.password {
            let secret = Zeroizing::new(secret);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ensure!(
                    metadata.permissions().mode() & 0o077 == 0,
                    "Keep the database password file accessible only to its owner"
                );
            }
            config.password(secret.as_bytes());
        }
        Ok(Self {
            config,
            client: Mutex::new(None),
            origin: origin.to_owned(),
            cluster_id: settings.cluster_id,
        })
    }
    pub(super) async fn connection(&self) -> Result<Arc<Client>> {
        timeout(DEADLINE, async {
            let mut guard = self.client.lock().await;
            if let Some(c) = guard.as_ref().filter(|c| !c.is_closed()) {
                return Ok(c.clone());
            }
            let (client, connection) = self
                .config
                .connect(NoTls)
                .await
                .context("Connect to the local director database")?;
            tokio::spawn(async move {
                let _ = connection.await;
            });
            let row = client
                .query_one(
                    "SELECT id::text FROM ruca_relay.cluster WHERE singleton",
                    &[],
                )
                .await?;
            ensure!(
                Uuid::parse_str(row.try_get(0)?)? == self.cluster_id,
                "Director database cluster identity changed"
            );
            let client = Arc::new(client);
            *guard = Some(client.clone());
            Ok(client)
        })
        .await
        .context("Director database connection timed out")?
    }
    pub(super) async fn lookup(&self, host: &str) -> Result<Option<(String, String)>> {
        let db = self.connection().await?;
        let row = timeout(DEADLINE, db.query_opt(ROUTE, &[&self.origin, &host])).await??;
        row.map(|r| Ok((r.try_get(0)?, r.try_get(1)?))).transpose()
    }
    pub(super) async fn place(&self, host: &str, owner: &str, cell: &str) -> Result<String> {
        let db = self.connection().await?;
        timeout(
            DEADLINE,
            db.execute(PLACE, &[&self.origin, &host, &owner, &cell]),
        )
        .await??;
        // A concurrent director may have chosen another cell. Both must register the winner.
        let (saved, origin) = self.lookup(host).await?.context("Missing assigned host")?;
        ensure!(saved == owner, "host owner mismatch");
        Ok(origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn a_bound_directory_requires_its_database_and_preserves_existing_sqlite_placements()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cluster = Uuid::new_v4();
        let db = Store::open(dir.path())?;
        db.select_routes(None)?;
        db.select_routes(Some(cluster))?;
        drop(db);
        let reopened = Store::open(dir.path())?;
        assert!(reopened.select_routes(None).is_err());
        assert!(reopened.select_routes(Some(Uuid::new_v4())).is_err());
        reopened.select_routes(Some(cluster))?;
        let legacy = tempfile::tempdir()?;
        let original = Store::open(legacy.path())?;
        original.place("abcdefghijklmnop", "owner", "https://west.test")?;
        assert!(original.select_routes(Some(cluster)).is_err());
        assert_eq!(original.placement("abcdefghijklmnop")?.unwrap().0, "owner");
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires RUCA_TEST_DIRECTOR_POSTGRES_FILE and a dedicated initialized PostgreSQL database"]
    async fn independent_directors_agree_on_owner_and_cell_after_concurrent_insert_and_reconnect()
    -> Result<()> {
        let config = std::env::var_os("RUCA_TEST_DIRECTOR_POSTGRES_FILE")
            .context("Specify the test database configuration")?;
        let origin = format!("https://{}.director.test", Uuid::new_v4());
        let open = || Routes::load(Path::new(&config), &origin);
        let one = open()?;
        let two = open()?;
        let id = "abcdefghijklmnop";
        assert!(one.lookup(id).await?.is_none());
        let (a, b) = tokio::join!(
            one.place(id, "owner", "https://west.test"),
            two.place(id, "owner", "https://east.test")
        );
        let selected = a?;
        assert_eq!(selected, b?);
        assert!(
            two.place(id, "stranger", "https://east.test")
                .await
                .is_err()
        );
        drop(one);
        drop(two);
        assert_eq!(open()?.lookup(id).await?, Some(("owner".into(), selected)));
        let mut different = open()?;
        different.cluster_id = Uuid::new_v4();
        assert!(different.connection().await.is_err());
        let one = open()?;
        let two = open()?;
        let contested = "ownerconflict123";
        let (a, b) = tokio::join!(
            one.place(contested, "a", "https://east.test"),
            two.place(contested, "b", "https://west.test")
        );
        assert_ne!(a.is_ok(), b.is_ok());
        Ok(())
    }
}
