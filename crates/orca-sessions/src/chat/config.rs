//! Portable, owner-reviewed Ruca bot configurations. Applying a plan only registers local records.
use super::{
    bots::{Role, validate_prompt},
    memory::credential_like,
    *,
};
use ring::digest::{SHA256, digest};
use rusqlite::Transaction;
use std::{collections::BTreeSet, fs::OpenOptions};

const MAX_BYTES: usize = 1024 * 1024;
const FORMAT: &str = "ruca.bot.profile";

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS bot_profile_imports(plan TEXT PRIMARY KEY,bot TEXT NOT NULL UNIQUE);")
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Role", deny_unknown_fields)]
struct PortableRole {
    name: String,
    purpose: String,
    watches: Option<String>,
    does: Option<String>,
    reports: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedPrompt {
    pub name: String,
    pub prompt: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    format: String,
    version: u8,
    pub provider: Provider,
    #[serde(with = "PortableRole")]
    pub role: Role,
    pub saved_prompts: Vec<NamedPrompt>,
}
#[derive(Serialize)]
pub struct Preview {
    pub plan: String,
    pub source_sha256: String,
    #[serde(serialize_with = "crate::serialize_path")]
    pub workspace: PathBuf,
    pub action: &'static str,
    pub existing_bot: Option<String>,
    pub profile: Profile,
}
#[derive(Serialize)]
pub struct Applied {
    pub bot: String,
    pub plan: String,
    pub created: bool,
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes).as_ref())
}
fn check_profile(p: &mut Profile) -> io::Result<()> {
    if p.format != FORMAT || p.version != 1 {
        return Err(invalid("Expected a version 1 ruca.bot.profile document"));
    }
    p.role.validate()?;
    if [&p.role.name, &p.role.purpose]
        .into_iter()
        .chain(
            [&p.role.watches, &p.role.does, &p.role.reports]
                .into_iter()
                .filter_map(Option::as_ref),
        )
        .any(|s| credential_like(s))
    {
        return Err(invalid("The bot role contains credential-like text"));
    }
    if p.saved_prompts.len() > 64 {
        return Err(invalid("A portable profile holds at most 64 named prompts"));
    }
    let mut names = BTreeSet::new();
    for item in &p.saved_prompts {
        let canonical = validate_prompt(&item.name, &item.prompt)?;
        if canonical != item.name || !names.insert(canonical) {
            return Err(invalid("Use distinct, trimmed saved prompt names"));
        }
        if credential_like(canonical) || item.prompt.lines().any(credential_like) {
            return Err(invalid("A saved prompt contains credential-like text"));
        }
    }
    Ok(())
}
fn read_profile(file: &Path) -> io::Result<(String, Profile)> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK);
    if !file.metadata()?.is_file() {
        return Err(invalid("Select a regular JSON profile file"));
    }
    let f = opts.open(file)?;
    if !f.metadata()?.is_file() || f.metadata()?.len() > MAX_BYTES as u64 {
        return Err(invalid("Select a regular JSON profile of at most 1 MiB"));
    }
    let mut bytes = Vec::new();
    f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid("Profile exceeds 1 MiB"));
    }
    let mut profile: Profile = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("Invalid portable profile document or unsupported fields"))?;
    check_profile(&mut profile)?;
    Ok((sha(&bytes), profile))
}

impl Chats {
    pub fn export_config(&self, bot: Uuid, all: bool, only: &[String]) -> io::Result<Vec<u8>> {
        if all && !only.is_empty() {
            return Err(invalid("Choose all prompts or explicitly named prompts"));
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let b = self.bot(bot)?;
        let names: BTreeSet<_> = only.iter().collect();
        if names.len() != only.len() || names.len() > 64 {
            return Err(invalid("Choose at most 64 distinct saved prompts"));
        }
        let (n, size): (u64, u64) = if all {
            tx.query_row("SELECT count(*),coalesce(sum(length(CAST(name AS BLOB))+length(CAST(prompt AS BLOB))),0) FROM bot_prompts WHERE bot=?",
            [bot.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(db_err)?
        } else {
            (0, 0)
        };
        if n > 64 || size > MAX_BYTES as u64 {
            return Err(invalid(
                "Select fewer prompts to fit the portable profile limits",
            ));
        }
        let prompts = if all {
            self.prompts(bot)?
        } else {
            names
                .into_iter()
                .map(|name| Ok((name.clone(), self.saved_prompt(bot, name)?)))
                .collect::<io::Result<Vec<_>>>()?
        };
        let mut p = Profile {
            format: FORMAT.into(),
            version: 1,
            provider: b.provider,
            role: b.role,
            saved_prompts: prompts
                .into_iter()
                .map(|(name, prompt)| NamedPrompt { name, prompt })
                .collect(),
        };
        check_profile(&mut p)?;
        let mut bytes = serde_json::to_vec_pretty(&p)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err(invalid(
                "Select fewer prompts to fit the 1 MiB profile limit",
            ));
        }
        Ok(bytes)
    }

    pub fn preview_config(
        &self,
        file: &Path,
        cwd: &Path,
        name: Option<&str>,
        omit_prompts: bool,
    ) -> io::Result<Preview> {
        let (source_sha256, mut profile) = read_profile(file)?;
        let workspace = cwd.canonicalize()?;
        if !workspace.is_dir() {
            return Err(invalid("Select a local workspace directory"));
        }
        if let Some(name) = name {
            profile.role.name = name.to_owned()
        }
        if omit_prompts {
            profile.saved_prompts.clear()
        }
        check_profile(&mut profile)?;
        // Bind review to the exact input bytes, actual destination, and every effective field.
        let plan = sha(&serde_json::to_vec(&(
            "ruca.bot.import.v1",
            &source_sha256,
            workspace.as_os_str(),
            &profile,
        ))?);
        let (action, existing_bot) = self.config_action(&plan, &workspace, &profile.role.name)?;
        Ok(Preview {
            plan,
            source_sha256,
            workspace,
            action,
            existing_bot,
            profile,
        })
    }
    fn config_action(
        &self,
        plan: &str,
        cwd: &Path,
        name: &str,
    ) -> io::Result<(&'static str, Option<String>)> {
        let old: Option<String> = self
            .db
            .query_row(
                "SELECT bot FROM bot_profile_imports WHERE plan=?",
                [plan],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if old.is_some() {
            return Ok(("already_imported", old));
        }
        let conflict:Option<String>=self.db.query_row("SELECT id FROM bots WHERE cwd=? AND json_extract(role,'$.name')=? COLLATE NOCASE ORDER BY id LIMIT 1",
            params![serde_json::to_vec(cwd.as_os_str())?,name],|r|r.get(0)).optional().map_err(db_err)?;
        if conflict.is_some() {
            Ok(("name_in_use", conflict))
        } else {
            Ok(("create", None))
        }
    }
    pub fn apply_config(
        &self,
        file: &Path,
        cwd: &Path,
        name: Option<&str>,
        omit_prompts: bool,
        approved: &str,
    ) -> io::Result<Applied> {
        let preview = self.preview_config(file, cwd, name, omit_prompts)?;
        if preview.plan != approved {
            return Err(invalid(
                "The source or import options differ from the reviewed plan",
            ));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let (action, existing) =
            self.config_action(approved, &preview.workspace, &preview.profile.role.name)?;
        match (action, existing) {
            ("already_imported", Some(bot)) => {
                return Ok(Applied {
                    bot,
                    plan: approved.into(),
                    created: false,
                });
            }
            ("name_in_use", _) => {
                return Err(invalid(
                    "This workspace already has a bot with that name. Preview a distinct name",
                ));
            }
            _ => {}
        }
        let bot = self.register_bot(
            &preview.workspace,
            preview.profile.provider,
            preview.profile.role,
        )?;
        if self.bot(bot)?.cwd != preview.workspace {
            return Err(invalid(
                "The target workspace changed during import. Review a new plan",
            ));
        }
        for p in preview.profile.saved_prompts {
            self.save_prompt(bot, &p.name, &p.prompt)?
        }
        tx.execute(
            "INSERT INTO bot_profile_imports(plan,bot) VALUES(?,?)",
            params![approved, bot.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Applied {
            bot: bot.to_string(),
            plan: approved.into(),
            created: true,
        })
    }
}
