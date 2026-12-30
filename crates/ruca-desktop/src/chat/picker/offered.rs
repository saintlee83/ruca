//! The skills and commands of the chat's agent, as last read for the `/` list.
use super::super::{Provider, Store};
use crate::{
    job::Job,
    skills::{
        offers::{Offer, offers},
        places::Own,
    },
};
use eframe::egui;
use ruca_sessions::Uuid;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// How old they may get while the list is open.
pub(super) const FRESH: Duration = Duration::from_secs(10);

/// Whose they are.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::chat) struct Of {
    pub agent: Provider,
    pub workspace: PathBuf,
    /// The provider account of the chat, which can have a folder of its own.
    pub account: Option<String>,
    /// The chat if it is a bot's, or the bot that a new one is for: it can have skills of its own.
    pub chat: Option<Uuid>,
    pub bot: Option<Uuid>,
}

#[derive(Default)]
pub(in crate::chat) struct Offered {
    of: Option<Of>,
    list: Vec<Offer>,
    read: Option<Instant>,
    scan: Option<Job<Vec<Offer>>>,
}

impl Offered {
    /// Reads those of `of` off the window's thread, unless they were read less than `age` ago.
    /// `still`: the rows keep their places, as one of them was gone to.
    pub fn look(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        of: Of,
        age: Duration,
        still: bool,
    ) {
        if self.of.as_ref() != Some(&of) {
            *self = Self {
                of: Some(of.clone()),
                ..Self::default()
            };
        }
        if !still && let Some(found) = self.scan.as_ref().and_then(Job::poll) {
            self.scan = None;
            self.read = Some(Instant::now());
            self.list = found.unwrap_or_default();
        }
        if self.scan.is_none() && self.read.is_none_or(|at| at.elapsed() >= age) {
            let own = Own::found();
            let sessions = sessions.clone();
            self.scan = Some(Job::start(ctx, move || {
                let own = match &of.account {
                    None => own,
                    Some(name) => {
                        let accounts = sessions.chats()?.accounts()?;
                        let mut accounts = accounts.into_iter();
                        let account = accounts.find(|a| a.provider == of.agent && a.name == *name);
                        // One that is gone has no folder, and not that of the others.
                        let folder = account.map(|account| account.home);
                        own.with(of.agent, folder.unwrap_or_default())
                    }
                };
                let bot = match (of.chat, of.bot) {
                    (Some(chat), _) => sessions.chats()?.skills_of_chat(chat)?,
                    (_, Some(bot)) => Some(sessions.chats()?.bot_skills_folder(bot)),
                    _ => None,
                };
                let projects = if of.chat.is_some() || of.bot.is_some() {
                    sessions.chats()?.linked_skill_folders(of.chat, of.bot)?
                } else {
                    vec![]
                };
                Ok(offers(
                    of.agent,
                    &own,
                    &of.workspace,
                    bot.into_iter().chain(projects),
                ))
            }));
        }
    }

    /// Whether nothing is known of them yet.
    pub fn loading(&self) -> bool {
        self.read.is_none() && self.scan.is_some()
    }

    /// Those of `agent`, by name.
    pub fn list(&self, agent: Provider) -> &[Offer] {
        match &self.of {
            Some(of) if of.agent == agent => &self.list,
            _ => &[],
        }
    }

    /// Commands of `agent` as if they had been read.
    #[cfg(test)]
    pub fn commands(agent: Provider, names: &[&str]) -> Self {
        Self {
            of: Some(Of {
                agent,
                workspace: PathBuf::new(),
                account: None,
                chat: None,
                bot: None,
            }),
            list: names.iter().map(|name| Offer::command(name)).collect(),
            read: Some(Instant::now()),
            scan: None,
        }
    }

    /// Reads them as if for the first time, and finds the command `name` once the gate is gone.
    #[cfg(test)]
    pub fn stall(
        &mut self,
        ctx: &egui::Context,
        name: &'static str,
    ) -> std::sync::mpsc::Sender<()> {
        let (gate, gone) = std::sync::mpsc::channel();
        *self = Self {
            of: self.of.take(),
            scan: Some(Job::start(ctx, move || {
                let _ = gone.recv();
                Ok(vec![Offer::command(name)])
            })),
            ..Self::default()
        };
        gate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn those_of_another_agent_or_workspace_are_never_shown() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("a/.git"))?;
        for (place, name) in [("a/.claude/skills", "pdf"), ("a/.agents/skills", "zip")] {
            let folder = root.path().join(place).join(name);
            fs::create_dir_all(&folder)?;
            let head = format!("---\nname: {name}\ndescription: x\n---\n");
            fs::write(folder.join("SKILL.md"), head)?;
        }
        let store = Store::at(&root.path().join("profile"))?;
        let ctx = egui::Context::default();
        let of = |agent, workspace: &str| Of {
            agent,
            workspace: root.path().join(workspace),
            account: None,
            chat: None,
            bot: None,
        };
        let (claude, codex) = (Provider::Claude, Provider::Codex);
        let mut offered = Offered::default();
        for (agent, other, name) in [
            (claude, codex, "pdf"),
            (codex, claude, "zip"),
            (claude, codex, "pdf"),
        ] {
            offered.look(&ctx, &store, of(agent, "a"), FRESH, false);
            assert!(offered.list(agent).is_empty(), "the old ones in between");
            let until = Instant::now() + Duration::from_secs(90);
            while offered.loading() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
                offered.look(&ctx, &store, of(agent, "a"), FRESH, false);
            }
            let names = offered.list(agent).iter().map(|offer| &*offer.name);
            assert_eq!(names.collect::<Vec<_>>(), [name]);
            assert!(offered.list(other).is_empty());
        }
        offered.look(&ctx, &store, of(claude, "b"), FRESH, false);
        assert!(offered.list(claude).is_empty());
        Ok(())
    }

    #[test]
    fn they_are_read_again_when_asked_and_stay_in_place_while_one_is_marked() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let commands = root.path().join(".claude/commands");
        fs::create_dir_all(&commands)?;
        fs::create_dir(root.path().join(".git"))?;
        fs::write(commands.join("one.md"), "")?;
        let store = Store::at(&root.path().join("profile"))?;
        let ctx = egui::Context::default();
        let of = Of {
            agent: Provider::Claude,
            workspace: root.path().to_owned(),
            account: None,
            chat: None,
            bot: None,
        };
        let mut offered = Offered::default();
        let mut wait = |age, still, count: usize| {
            let until = Instant::now() + Duration::from_secs(90);
            loop {
                offered.look(&ctx, &store, of.clone(), age, still);
                let done = offered.list(of.agent).len() == count && offered.scan.is_none();
                if done {
                    return offered.read;
                }
                assert!(Instant::now() < until, "{count}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let read = wait(Duration::MAX, false, 1);
        fs::write(commands.join("two.md"), "")?;
        // Nothing is read while the list is fresh.
        assert_eq!(wait(FRESH, false, 1), read);
        offered.look(&ctx, &store, of.clone(), Duration::ZERO, true);
        std::thread::sleep(Duration::from_millis(300));
        offered.look(&ctx, &store, of.clone(), FRESH, true);
        assert_eq!(offered.list(of.agent).len(), 1);
        let until = Instant::now() + Duration::from_secs(90);
        while offered.list(of.agent).len() == 1 {
            assert!(Instant::now() < until);
            offered.look(&ctx, &store, of.clone(), FRESH, false);
        }
        assert_eq!(offered.list(of.agent).len(), 2);
        Ok(())
    }
}
