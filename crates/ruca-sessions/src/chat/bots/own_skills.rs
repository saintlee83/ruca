//! The skills an owner gives one bot, beside those its agent has already: copies in the bot's own
//! folder in Ruca's profile, which is laid out as a plugin. Claude Code and Copilot load it for one
//! run, and OpenCode takes its folder of skills.
//!
//! Ruca never changes a saved skill, and removes none while the bot works. So a turn can read them
//! in place, and its conversation finds them there again.
use super::{
    delete::{CHATS, working},
    *,
};
use ruca_workspace::skill_copy::{self, Contents};
use std::{ffi::OsStr, fs};

pub mod projects;

#[cfg(test)]
mod tests;

pub(super) const SKILLS: &str = "skills";
/// Agents call a skill `ruca-bot:<name>`.
const PLUGIN: &str =
    r#"{"name":"ruca-bot","description":"The skills of a Ruca bot","version":"1.0.0"}"#;

/// Whether `provider`, as a bot's turn runs it, takes skills without a change to its settings.
/// Codex receives an extra root in the turn's app-server. Gemini users can
/// insert a reviewed skill in one message, without a global installation.
pub fn supported(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::Claude
            | Provider::OpenCode
            | Provider::Copilot
            | Provider::Codex
            | Provider::Gemini
    )
}

fn check_name(name: &str) -> io::Result<()> {
    if Path::new(name).file_name() == Some(OsStr::new(name)) && !name.starts_with('.') {
        return Ok(());
    }
    Err(invalid(
        "The skill's folder needs a name that does not start with a dot. Rename the folder, then choose it again.",
    ))
}

pub(super) fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("A bot's skills need a Ruca profile whose path is UTF-8"))
}

/// `path` in a rule of Claude's, which is a pattern as in `.gitignore`, behind one more level of
/// backslashes: `[ab]` in a folder's name would open the folder next to it instead.
/// shortcut: a path with a `?`, or a `)` before a space, matches nothing in Claude 2.1.358, so the
/// agent cannot read what a skill refers to. Pass another option when somebody has such a profile.
fn literal(path: &str) -> String {
    let mut rule = String::new();
    for c in path.chars() {
        rule.push_str(match c {
            '\\' => r"\\\",
            '*' | '?' | '[' => r"\\",
            '(' | ')' => r"\",
            _ => "",
        });
        rule.push(c);
    }
    rule
}

/// Without the rule Claude would refuse to read what a skill refers to, outside its workspace.
pub(super) fn claude(cmd: &mut Command, folder: &Path) -> io::Result<()> {
    let mut path = text(folder)?.to_owned();
    if cfg!(windows) {
        path = format!("/{}", path.replace(':', "").replace('\\', "/"));
    }
    cmd.arg("--allowedTools")
        .arg(format!("Read(/{}/**)", literal(&path)));
    cmd.arg("--plugin-dir").arg(folder);
    Ok(())
}

impl Chats {
    pub(super) fn plugin_root(&self, bot: Uuid) -> PathBuf {
        self.store.root.join("bot-skills").join(bot.to_string())
    }

    fn bot_plugin(&self, bot: Uuid) -> PathBuf {
        let root = self.plugin_root(bot);
        // A manually reviewed Gemini instruction must not silently become
        // an executable skill after a switch to a different agent.
        if self
            .bot(bot)
            .is_ok_and(|bot| bot.provider == Provider::Gemini)
        {
            root.join("gemini-manual")
        } else {
            root
        }
    }

    /// The folder that holds the bot's skills, which may not be there yet.
    pub fn bot_skills_folder(&self, bot: Uuid) -> PathBuf {
        self.bot_plugin(bot).join(SKILLS)
    }

    /// The same for the bot whose skills the owner's next message in `chat` starts with.
    pub fn skills_of_chat(&self, chat: Uuid) -> io::Result<Option<PathBuf>> {
        let bot = self.lending_bot_of_chat(chat)?;
        Ok(bot.map(|bot| self.bot_skills_folder(bot)))
    }

    pub(in crate::chat) fn bot_skill_names(&self, bot: Uuid) -> io::Result<Vec<String>> {
        let listed = match self.bot_skills_folder(bot).read_dir() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            listed => listed?,
        };
        let mut names = vec![];
        for entry in listed {
            let entry = entry?;
            // One that is being copied has no SKILL.md there.
            if entry.path().join("SKILL.md").is_file() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Saves `contents` as the bot's skill `name`. Its next turns start with it.
    pub fn add_bot_skill(&self, bot: Uuid, name: &str, contents: &Contents) -> io::Result<()> {
        check_name(name)?;
        // The folder and a deletion review share the catalog's write lock.
        let _tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.bot(bot)?;
        let plugin = self.bot_plugin(bot);
        let root = self.plugin_root(bot);
        for folder in [root.parent().expect("it is in the profile"), &root, &plugin] {
            private::directory(folder)?;
        }
        let about = plugin.join(".claude-plugin");
        fs::create_dir_all(&about)?;
        let about = about.join("plugin.json");
        if !about.exists() {
            // Never half of it, which an agent that starts now would read.
            let mut file = tempfile::NamedTempFile::new_in(&plugin)?;
            file.write_all(PLUGIN.as_bytes())?;
            file.persist(about).map_err(|e| e.error)?;
        }
        let saved = skill_copy::save(contents, &plugin.join(SKILLS).join(name));
        saved.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => invalid(&format!(
                "This bot already has a skill in a folder named {name}. Remove that one first."
            )),
            _ => e,
        })
    }

    pub fn remove_bot_skill(&self, bot: Uuid, name: &str) -> io::Result<()> {
        check_name(name)?;
        let key = bot.to_string();
        self.settle(CHATS, &key)?;
        // No turn starts before this is over.
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        working(&tx, &key, "remove the skill")?;
        let gone = tempfile::tempdir_in(self.bot_plugin(bot))?;
        fs::rename(
            self.bot_skills_folder(bot).join(name),
            gone.path().join("skill"),
        )?;
        gone.close()
    }

    /// Include skills left by the bot's previous provider in the deletion review.
    pub(super) fn managed_skills(&self, id: Uuid) -> io::Result<Option<skill_copy::FolderVersion>> {
        let folder = self.plugin_root(id);
        let parent = folder.parent().expect("the private skill folder");
        if parent.try_exists()? && !parent.symlink_metadata()?.is_dir() {
            return Err(invalid(
                "The bot skills directory moved. Review it before deleting the bot.",
            ));
        }
        skill_copy::folder_version(&folder)
    }

    /// Stage the reviewed directory on the same volume. If SQLite refuses the commit
    /// the original remains available at its name, even if the provider was changed.
    pub(super) fn commit_without_skills(
        &self,
        id: Uuid,
        reviewed: Option<&skill_copy::FolderVersion>,
        commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let changed = || invalid("The bot's skills changed. Review them again.");
        let Some(version) = reviewed else {
            if self.managed_skills(id)?.is_some() {
                return Err(changed());
            }
            return commit();
        };
        let folder = self.plugin_root(id);
        let staged = folder.with_file_name(format!(".removing-{id}-{}", Uuid::new_v4()));
        ruca_workspace::rename_new(&folder, &staged)?;
        let finish = || {
            if skill_copy::folder_version(&staged)?.as_ref() != Some(version) {
                return Err(changed());
            }
            commit()
        };
        if let Err(error) = finish() {
            if let Err(reason) = ruca_workspace::rename_new(&staged, &folder) {
                return Err(io::Error::other(format!(
                    "The bot's skills are safe in {} but could not be put back. {reason}",
                    staged.display()
                )));
            }
            return Err(error);
        }
        fs::remove_dir_all(&staged).map_err(|why| {
            io::Error::other(format!(
                "The bot was removed. Its skill copies could not be cleared from {}. {why}",
                staged.display()
            ))
        })
    }

    /// The folder of the skills `turn` starts with.
    pub(super) fn skills_of_turn(&self, turn: Uuid) -> io::Result<Option<PathBuf>> {
        let Some(bot) = self.lending_bot(turn)? else {
            return Ok(None);
        };
        if self.bot_skill_names(bot)?.is_empty() {
            return Ok(None);
        }
        ruca_workspace::canonical_path(&self.bot_plugin(bot)).map(Some)
    }
}
