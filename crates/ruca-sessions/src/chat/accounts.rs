mod selection;
use super::*;
use rusqlite::Transaction;
pub use selection::Selection;
use std::process::Child;

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS provider_accounts(
            id INTEGER PRIMARY KEY, provider TEXT NOT NULL, name TEXT NOT NULL,
            home BLOB NOT NULL, active INTEGER NOT NULL DEFAULT 1);
         CREATE UNIQUE INDEX IF NOT EXISTS active_provider_account_name
            ON provider_accounts(provider,name) WHERE active=1;
         CREATE TABLE IF NOT EXISTS chat_provider_accounts(chat TEXT PRIMARY KEY, account INTEGER NOT NULL);
         CREATE VIEW IF NOT EXISTS chat_account_homes AS
            SELECT c.chat,a.provider,a.name,a.home,a.active FROM chat_provider_accounts c
            JOIN provider_accounts a ON a.id=c.account;",
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    pub name: String,
    pub active: bool,
}

pub(super) fn revoked() -> io::Error {
    invalid(
        "This conversation's provider account has been removed. Create a new conversation to select another account.",
    )
}

#[derive(Serialize)]
pub struct Account {
    pub provider: Provider,
    pub name: String,
    #[serde(serialize_with = "crate::serialize_path")]
    pub home: PathBuf,
}

pub(super) fn variable(provider: Provider) -> io::Result<&'static str> {
    match provider {
        Provider::Codex => Ok("CODEX_HOME"),
        Provider::Claude => Ok("CLAUDE_CONFIG_DIR"),
        _ => Err(invalid("Named provider homes support Codex and Claude")),
    }
}

fn private_home(path: &Path) -> io::Result<PathBuf> {
    // Check existence and the leaf before using helpers that can initialize storage.
    if !path.symlink_metadata()?.is_dir() {
        return Err(invalid(
            "Choose an existing private directory, without a final symlink",
        ));
    }
    let path = private::profile(&path.canonicalize()?)?;
    private::directory(&path)?;
    Ok(path)
}

fn decode_home(raw: &[u8]) -> io::Result<PathBuf> {
    Ok(PathBuf::from(serde_json::from_slice::<OsString>(raw)?))
}

fn check_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.trim() != name
        || name.len() > 128
        || name.chars().any(char::is_control)
    {
        return Err(invalid(
            "Choose an account name of 1–128 bytes without surrounding whitespace or control characters",
        ));
    }
    Ok(())
}

impl Chats {
    /// The home of the named account that this conversation uses, if it does.
    pub(super) fn account_home(&self, chat: Uuid) -> io::Result<Option<PathBuf>> {
        let sql = "SELECT home FROM chat_account_homes WHERE chat=?";
        self.db
            .query_row(sql, [chat.to_string()], |r| r.get::<_, Vec<u8>>(0))
            .optional()
            .map_err(db_err)?
            .map(|home| decode_home(&home))
            .transpose()
    }

    /// The home Codex keeps this conversation's session file in.
    pub(super) fn codex_home(&self, chat: Uuid) -> Option<PathBuf> {
        match self.account_home(chat).ok()? {
            Some(home) => Some(home),
            None => env::var_os("CODEX_HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .or_else(|| Some(dirs::home_dir()?.join(".codex"))),
        }
    }

    pub fn accounts(&self) -> io::Result<Vec<Account>> {
        let mut q = self.db.prepare("SELECT provider,name,home FROM provider_accounts WHERE active=1 ORDER BY provider,name").map_err(db_err)?;
        let mut rows = q.query([]).map_err(db_err)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            result.push(Account {
                provider: Provider::parse(&row.get::<_, String>(0).map_err(db_err)?)?,
                name: row.get(1).map_err(db_err)?,
                home: decode_home(&row.get::<_, Vec<u8>>(2).map_err(db_err)?)?,
            })
        }
        Ok(result)
    }

    pub fn add_account(
        &self,
        provider: Provider,
        name: &str,
        home: Option<&Path>,
    ) -> io::Result<Account> {
        variable(provider)?;
        check_name(name)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let accounts = self.accounts()?;
        if accounts
            .iter()
            .any(|a| a.provider == provider && a.name == name)
        {
            return Err(invalid("An active account already uses this name"));
        }
        let managed = self.store.root.join("provider-homes");
        let path = match home {
            Some(external) => {
                let path = private_home(external)?;
                if path.starts_with(&self.store.root) || self.store.root.starts_with(&path) {
                    return Err(invalid(
                        "Choose a separate private directory outside session storage",
                    ));
                }
                path
            }
            None => managed.join(Uuid::new_v4().to_string()),
        };
        if accounts
            .iter()
            .any(|a| path.starts_with(&a.home) || a.home.starts_with(&path))
        {
            return Err(invalid("Each account needs a separate provider home"));
        }
        if home.is_none() {
            private::directory(&managed)?;
            private::directory(&path)?;
        }
        let write = (|| {
            tx.execute(
                "INSERT INTO provider_accounts(provider,name,home) VALUES(?,?,?)",
                params![provider.name(), name, serde_json::to_vec(path.as_os_str())?],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)
        })();
        if write.is_err() && home.is_none() {
            let _ = fs::remove_dir(&path);
        }
        write?;
        Ok(Account {
            provider,
            name: name.into(),
            home: path,
        })
    }

    pub fn remove_account(&self, provider: Provider, name: &str) -> io::Result<()> {
        variable(provider)?;
        let changed = self
            .db
            .execute(
                "UPDATE provider_accounts SET active=0 WHERE provider=? AND name=? AND active=1",
                params![provider.name(), name],
            )
            .map_err(db_err)?;
        if changed == 0 {
            return Err(invalid("Unknown active account for this provider"));
        }
        Ok(())
    }

    pub(super) fn create_bound_chat(
        &self,
        cwd: &Path,
        provider: Provider,
        name: &str,
    ) -> io::Result<Uuid> {
        variable(provider)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let account: i64 = tx
            .query_row(
                "SELECT id FROM provider_accounts WHERE provider=? AND name=? AND active=1",
                params![provider.name(), name],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Unknown active account for this provider"))?;
        let id = self.insert_chat(cwd, provider)?;
        tx.execute(
            "INSERT INTO chat_provider_accounts(chat,account) VALUES(?,?)",
            params![id.to_string(), account],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    pub(super) fn spawn_with_account(
        &self,
        chat: Uuid,
        provider: Provider,
        cmd: &mut Command,
    ) -> io::Result<Child> {
        // Serialize revocation with the actual launch, including queued turns claimed after a restart.
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let home = tx
            .query_row(
                "SELECT home FROM chat_account_homes WHERE chat=? AND provider=? AND active=1",
                params![chat.to_string(), provider.name()],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(revoked)?;
        let home = decode_home(&home)?;
        if private_home(&home)? != home {
            return Err(invalid("The selected provider home has moved"));
        }
        selection::check_home(&tx, chat, &home)?;
        // What the owner gives a bot's own tools goes with the turn, unlike the rest.
        let tools: Vec<_> = cmd
            .get_envs()
            .filter(|(name, _)| {
                name.to_string_lossy()
                    .starts_with(bots::own_tools::launch::PREFIX)
            })
            .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
            .collect();
        delegation::provider_environment(cmd);
        cmd.envs(tools).env(variable(provider)?, home);
        cmd.spawn()
    }
}
