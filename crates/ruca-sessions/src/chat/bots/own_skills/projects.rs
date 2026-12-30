//! Skills linked from registered projects. A link is a grant to read the
//! project's skills on future turns. A private, short-lived plugin combines
//! them with the bot's own copies without writing into either source.
use super::*;
use ruca_workspace::{Store, canonical_path};
use std::{collections::BTreeSet, ffi::OsString, path::PathBuf};
use tempfile::TempDir;

const LIMIT: usize = 100;
const BYTES: usize = 64 * 1024 * 1024;

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_skill_projects(
            bot TEXT NOT NULL,project BLOB NOT NULL,provider TEXT NOT NULL,PRIMARY KEY(bot,project));
         CREATE TRIGGER IF NOT EXISTS skill_projects_removed AFTER DELETE ON bots
            BEGIN DELETE FROM bot_skill_projects WHERE bot=OLD.id; END;",
    )
    .map_err(db_err)
}

#[derive(Clone)]
pub struct Project {
    pub path: PathBuf,
    pub title: String,
    pub linked: bool,
    pub available: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Review {
    bot: Uuid,
    provider: Provider,
    pub path: PathBuf,
    pub folder: PathBuf,
    pub names: Vec<String>,
}

fn directory(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => Ok(true),
        _ => Err(invalid(
            "A project's skills folder must be a directory, not a link.",
        )),
    }
}

/// A shared folder takes precedence over one meant for Claude alone.
fn scan(project: &Path) -> io::Result<(PathBuf, Vec<String>)> {
    for base in [".agents", ".claude"] {
        let parent = project.join(base);
        let root = parent.join(SKILLS);
        if !directory(&parent)? || !directory(&root)? {
            continue;
        }
        if canonical_path(&root)? != root {
            return Err(invalid("A linked skills folder must stay in its project."));
        }
        let names = direct(&root)?;
        if !names.is_empty() {
            return Ok((root, names));
        }
    }
    Err(invalid(
        "No direct skill folders with SKILL.md were found in .agents/skills or .claude/skills.",
    ))
}

fn direct(root: &Path) -> io::Result<Vec<String>> {
    let mut names = vec![];
    for (seen, entry) in root.read_dir()?.enumerate() {
        if seen >= 2000 {
            return Err(invalid("There are too many entries in this skills folder."));
        }
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("A skill folder needs a UTF-8 name."))?;
        if name.starts_with('.') || !entry.file_type()?.is_dir() {
            continue;
        }
        let file = entry.path().join("SKILL.md");
        match file.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => {
                return Err(invalid("A linked SKILL.md must be a regular file."));
            }
            Ok(_) => (),
        }
        check_name(&name)?;
        if name.chars().any(char::is_control) || ruca_workspace::redact::shown(&name) != name {
            return Err(invalid("A skill folder has an unreadable name."));
        }
        names.push(name);
        if names.len() > LIMIT {
            return Err(invalid("Link up to 100 skills per bot."));
        }
    }
    names.sort();
    Ok(names)
}

impl Chats {
    fn project_store(&self) -> Store {
        Store::new(self.store.root.parent().expect("profile").to_owned())
    }

    fn linked(&self, bot: Uuid, provider: Option<Provider>) -> io::Result<BTreeSet<PathBuf>> {
        let mut q = self
            .db
            .prepare("SELECT project FROM bot_skill_projects WHERE bot=?1 AND (?2 IS NULL OR provider=?2)")
            .map_err(db_err)?;
        let rows = q
            .query_map(
                params![bot.to_string(), provider.map(Provider::name)],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .map_err(db_err)?;
        rows.map(|row| {
            let path: OsString = serde_json::from_slice(&row.map_err(db_err)?)?;
            Ok(path.into())
        })
        .collect()
    }

    pub fn bot_skill_projects(&self, bot: Uuid) -> io::Result<Vec<Project>> {
        let provider = self.bot(bot)?.provider;
        let mut linked = self.linked(bot, None)?;
        let active = self.linked(bot, Some(provider))?;
        let mut list = vec![];
        for project in self.project_store().list()? {
            let linked = linked.remove(&project.path);
            let title = if linked && !active.contains(&project.path) {
                format!("{} (inactive after agent change)", project.name)
            } else {
                project.name
            };
            list.push(Project {
                linked,
                available: true,
                path: project.path,
                title,
            });
        }
        for path in linked {
            list.push(Project {
                path,
                title: "Missing project".to_owned(),
                linked: true,
                available: false,
            });
        }
        list.sort_by_key(|p| !p.linked);
        Ok(list)
    }

    pub fn review_bot_project(&self, bot: Uuid, path: &Path) -> io::Result<Review> {
        let provider = self.bot(bot)?.provider;
        if canonical_path(path)? != path || self.project_store().get(path)?.path != path {
            return Err(invalid("Select a registered local project."));
        }
        let (folder, names) = scan(path)?;
        let mut occupied: BTreeSet<_> = self
            .bot_skill_names(bot)?
            .into_iter()
            .map(|name| name.to_lowercase())
            .collect();
        for other in self.linked(bot, Some(provider))? {
            if other != path {
                let known = self.project_store().get(&other)?;
                occupied.extend(
                    scan(&known.path)?
                        .1
                        .into_iter()
                        .map(|name| name.to_lowercase()),
                );
            }
        }
        for name in &names {
            if !occupied.insert(name.to_lowercase()) {
                return Err(invalid(&format!(
                    "The bot already has a skill folder named {name}."
                )));
            }
        }
        if occupied.len() > LIMIT {
            return Err(invalid("Link up to 100 skills per bot."));
        }
        Ok(Review {
            bot,
            provider,
            path: path.to_owned(),
            folder,
            names,
        })
    }

    pub fn link_bot_project(&self, review: &Review) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if &self.review_bot_project(review.bot, &review.path)? != review {
            return Err(invalid("The project skills changed. Review them again."));
        }
        tx.execute(
            "INSERT INTO bot_skill_projects(bot,project,provider) VALUES(?,?,?)
             ON CONFLICT(bot,project) DO UPDATE SET provider=excluded.provider",
            params![
                review.bot.to_string(),
                serde_json::to_vec(review.path.as_os_str())?,
                review.provider.name()
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn unlink_bot_project(&self, bot: Uuid, path: &Path) -> io::Result<()> {
        self.db
            .execute(
                "DELETE FROM bot_skill_projects WHERE bot=? AND project=?",
                params![bot.to_string(), serde_json::to_vec(path.as_os_str())?],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn project_folders(&self, bot: Uuid) -> io::Result<Vec<PathBuf>> {
        let provider = self.bot(bot)?.provider;
        self.linked(bot, Some(provider))?
            .into_iter()
            .map(|path| {
                if self.project_store().get(&path)?.path != path || canonical_path(&path)? != path {
                    return Err(invalid(
                        "A linked project changed. Unlink it under Bot skills.",
                    ));
                }
                Ok(scan(&path)?.0)
            })
            .collect()
    }

    /// The slash picker uses the same links as the next turn. A hand-off or
    /// restricted look-around chat does not inherit the bot's folders.
    pub fn linked_skill_folders(
        &self,
        chat: Option<Uuid>,
        bot: Option<Uuid>,
    ) -> io::Result<Vec<PathBuf>> {
        let bot = match chat {
            Some(chat) => self.lending_bot_of_chat(chat)?,
            None => bot,
        };
        bot.map_or(Ok(vec![]), |bot| self.project_folders(bot))
    }

    pub(in crate::chat) fn project_skills_for_turn(
        &self,
        turn: Uuid,
        own: Option<&Path>,
    ) -> io::Result<Option<TempDir>> {
        let Some(bot) = self.lending_bot(turn)? else {
            return Ok(None);
        };
        if self.bot(bot)?.provider == Provider::Gemini {
            return Ok(None);
        }
        let roots = self.project_folders(bot)?;
        if roots.is_empty() {
            return Ok(None);
        }
        let folders = own
            .map(|folder| folder.join(SKILLS))
            .into_iter()
            .chain(roots);
        assemble(&self.store.root.join(turn.to_string()), folders).map(Some)
    }
}

fn assemble(parent: &Path, folders: impl IntoIterator<Item = PathBuf>) -> io::Result<TempDir> {
    let plugin = tempfile::Builder::new()
        .prefix("bot-skills-")
        .tempdir_in(parent)?;
    let about = plugin.path().join(".claude-plugin");
    fs::create_dir(&about)?;
    fs::write(about.join("plugin.json"), PLUGIN)?;
    let mut used = BTreeSet::new();
    let mut bytes = 0;
    for folder in folders {
        if canonical_path(&folder)? != folder {
            return Err(invalid("A linked skills folder moved. Review it again."));
        }
        for name in direct(&folder)? {
            if !used.insert(name.to_lowercase()) {
                return Err(invalid(&format!(
                    "Two linked skills use the folder {name}. Unlink one project first."
                )));
            }
            let contents = skill_copy::read_below(&folder, Path::new(&name))?;
            bytes += contents.bytes();
            if bytes > BYTES || used.len() > LIMIT {
                return Err(invalid(
                    "This bot's linked skills exceed 100 folders or 64 MiB.",
                ));
            }
            skill_copy::save(&contents, &plugin.path().join(SKILLS).join(name))?;
        }
    }
    Ok(plugin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::bots::own_tools::tests::fixture;

    fn sample(path: &Path, title: &str) -> io::Result<()> {
        fs::create_dir_all(path)?;
        fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {title}\ndescription: Test\n---\n"),
        )
    }

    #[test]
    fn registered_projects_are_reviewed_reloaded_and_unlinked_without_touching_the_source()
    -> io::Result<()> {
        let (temp, chats, bot) = fixture()?;
        let project = canonical_path(temp.path())?.join("team");
        let folder = project.join(".agents/skills");
        sample(&folder.join("pdf"), "pdf")?;
        assert!(chats.review_bot_project(bot, &project).is_err());
        let registered = chats
            .project_store()
            .add_as(&project, ruca_workspace::ProjectKind::Folder)?;
        assert_eq!(registered.path, project);
        let review = chats.review_bot_project(bot, &registered.path)?;
        assert_eq!(review.names, ["pdf"]);
        sample(&folder.join("code"), "code")?;
        assert!(chats.link_bot_project(&review).is_err());
        chats.link_bot_project(&chats.review_bot_project(bot, &project)?)?;
        assert!(chats.bot_skill_projects(bot)?[0].linked);
        assert_eq!(
            chats.linked_skill_folders(None, Some(bot))?,
            std::slice::from_ref(&folder)
        );
        let plugin = assemble(temp.path(), chats.project_folders(bot)?)?;
        let copy = plugin.path().join("skills/pdf/SKILL.md");
        assert!(fs::read_to_string(&copy)?.contains("name: pdf"));
        sample(&folder.join("pdf"), "updated")?;
        assert!(!fs::read_to_string(&copy)?.contains("updated"));
        let second = assemble(temp.path(), chats.project_folders(bot)?)?;
        assert!(fs::read_to_string(second.path().join("skills/pdf/SKILL.md"))?.contains("updated"));
        drop(plugin);
        assert!(!copy.exists());
        chats.project_store().remove(&project)?;
        assert!(chats.project_folders(bot).is_err());
        assert!(!chats.bot_skill_projects(bot)?[0].available);
        chats.unlink_bot_project(bot, &project)?;
        assert!(chats.project_folders(bot)?.is_empty());
        assert!(folder.join("pdf/SKILL.md").is_file());
        Ok(())
    }

    #[test]
    fn switching_an_agent_never_turns_manual_gemini_skills_into_executable_ones() -> io::Result<()>
    {
        let (temp, chats, bot) = fixture()?;
        let switch = |provider: Provider| -> io::Result<()> {
            chats
                .db
                .execute(
                    "UPDATE bots SET provider=? WHERE id=?",
                    params![provider.name(), bot.to_string()],
                )
                .map_err(db_err)?;
            Ok(())
        };
        let project = canonical_path(temp.path())?.join("team");
        sample(&project.join(".agents/skills/linked"), "linked")?;
        chats
            .project_store()
            .add_as(&project, ruca_workspace::ProjectKind::Folder)?;
        switch(Provider::Gemini)?;
        let review = chats.review_bot_project(bot, &project)?;
        chats.link_bot_project(&review)?;
        chats.add_bot_skill(
            bot,
            "manual",
            &skill_copy::Contents::of_doc(b"instructions".to_vec()),
        )?;
        let file = chats.bot_skills_folder(bot).join("manual/SKILL.md");
        assert!(file.is_file());
        assert_eq!(chats.project_folders(bot)?.len(), 1);
        switch(Provider::Claude)?;
        assert!(chats.link_bot_project(&review).is_err());
        assert!(chats.project_folders(bot)?.is_empty());
        assert!(chats.bot_skill_names(bot)?.is_empty());
        assert!(file.is_file());
        switch(Provider::Gemini)?;
        assert_eq!(chats.bot_skill_names(bot)?, ["manual"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_escape_the_source_and_two_projects_cannot_replace_one_another()
    -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?;
        let a = path.join("a/.agents/skills");
        let b = path.join("b/.agents/skills");
        sample(&a.join("PDF"), "PDF")?;
        sample(&b.join("pdf"), "pdf")?;
        assert!(assemble(&path, [a.clone(), b.clone()]).is_err());
        symlink(b.join("pdf/SKILL.md"), a.join("PDF/escape"))?;
        assert!(assemble(&path, [a]).is_err());
        symlink(&b, path.join("other"))?;
        assert!(assemble(&path, [path.join("other")]).is_err());
        Ok(())
    }
}
