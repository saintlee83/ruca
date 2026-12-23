//! Do not create a thread, mark it read, or populate a bench until the
//! originating editor's Save / Discard / Cancel decision has settled.
use super::{AUTOMATIONS, HOME, HOME_TITLE};
use crate::{Desktop, Page, chat::Chat, navigation::Navigation, tabs::Tab};
use ruca_sessions::{
    Uuid,
    chat::{
        Provider,
        bots::{Bot, inbox::Entry},
    },
};
use ruca_workspace::{Project, simplified_path};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Visit {
    bot: Uuid,
    folder: PathBuf,
    target: Target,
    /// Asked for by a `ruca://` link, which any web page can hold.
    linked: bool,
}

enum Target {
    Home {
        just_created: bool,
    },
    New,
    Existing {
        session: Uuid,
        title: String,
        version: String,
        home: bool,
    },
}

impl Visit {
    pub(crate) fn home(bot: Uuid, folder: PathBuf) -> Self {
        Self {
            bot,
            folder,
            target: Target::Home {
                just_created: false,
            },
            linked: false,
        }
    }

    pub(super) fn created(bot: Uuid, folder: PathBuf) -> Self {
        Self {
            bot,
            folder,
            target: Target::Home { just_created: true },
            linked: false,
        }
    }

    pub(super) fn new_chat(bot: Uuid, folder: PathBuf) -> Self {
        Self {
            bot,
            folder,
            target: Target::New,
            linked: false,
        }
    }

    /// A chat named by a record, whose read state is not known here.
    pub(super) fn recorded(bot: Uuid, folder: PathBuf, session: Uuid, title: String) -> Self {
        Self {
            bot,
            folder,
            target: Target::Existing {
                session,
                title,
                version: String::new(),
                home: false,
            },
            linked: false,
        }
    }

    /// A chat a link names: `home` for the bot's Home Chat.
    pub(super) fn linked(bot: &Bot, session: Uuid, home: bool) -> Self {
        let title = if home {
            HOME_TITLE.to_owned()
        } else {
            format!("{} Chat", bot.role.name)
        };
        let mut visit = Self::recorded(bot.id, bot.cwd.clone(), session, title);
        if let Target::Existing { home: at, .. } = &mut visit.target {
            *at = home;
        }
        visit.linked = true;
        visit
    }

    pub(super) fn existing(bot: Uuid, folder: &Path, entry: &Entry) -> Self {
        Self {
            bot,
            folder: folder.to_owned(),
            target: Target::Existing {
                session: entry.session_id,
                title: entry.title.clone(),
                version: entry.version.clone(),
                home: entry.kind == "thread" && entry.title == HOME,
            },
            linked: false,
        }
    }
}

impl Desktop {
    pub(crate) fn request_bot(&mut self, visit: Visit) {
        if self.next.is_some() || !self.settings.bots.enabled {
            return;
        }
        if self
            .workspace
            .as_deref()
            .is_some_and(|current| simplified_path(current) == simplified_path(&visit.folder))
        {
            self.visit_bot(visit);
        } else {
            self.next = Some(Navigation::Bot(visit));
        }
    }

    pub(crate) fn visit_bot(&mut self, visit: Visit) {
        let on_screen = visit.linked.then(|| self.chats_on_screen());
        if let Err(error) = self.visit_bot_checked(visit) {
            self.error = Some(error.to_string());
        }
        if let Some(on_screen) = on_screen {
            self.hold_queues(&on_screen);
        }
    }

    pub(crate) fn bot_owner(&self, folder: &Path) -> io::Result<(Project, PathBuf)> {
        let folder = simplified_path(folder);
        let unavailable = || {
            io::Error::other(format!(
                "Open {} as an active Ruca workspace before opening this bot.",
                folder.display()
            ))
        };
        // Never substitute a project's primary checkout for a vanished,
        // unregistered or archived linked worktree.
        let project = self
            .projects
            .iter()
            .find(|p| {
                simplified_path(&p.path) == folder
                    || self
                        .listed(p)
                        .0
                        .iter()
                        .any(|w| simplified_path(&w.path) == folder)
            })
            .ok_or_else(unavailable)?;
        let current = self.store.get(&project.path)?;
        if current.path != project.path || current.kind != project.kind {
            return Err(unavailable());
        }
        let workspace = self
            .store
            .workspaces(&current, false)?
            .into_iter()
            .find(|w| simplified_path(&w.path) == folder)
            .ok_or_else(unavailable)?;
        Ok((current, workspace.path))
    }

    fn visit_bot_checked(&mut self, visit: Visit) -> io::Result<()> {
        let chats = self.sessions.chats()?;
        let bot = chats.bot(visit.bot)?;
        if bot.role.name == AUTOMATIONS || bot.cwd != visit.folder || !self.settings.bots.enabled {
            return Err(io::Error::other("This bot is no longer available."));
        }
        let (project, workspace) = self.bot_owner(&visit.folder)?;
        if workspace.canonicalize()? != bot.cwd {
            return Err(io::Error::other("This bot’s folder has moved."));
        }
        let (session, title, home, fresh, seen) = match visit.target {
            Target::Home { just_created } => {
                let chat = chats.open_bot_thread(bot.id, HOME)?;
                let version = self
                    .bot_list
                    .rows
                    .iter()
                    .find(|row| row.bot.id == bot.id)
                    .and_then(|row| row.entries.iter().find(|e| e.session_id == chat))
                    .map(|entry| entry.version.clone());
                (chat, HOME_TITLE.to_owned(), true, just_created, version)
            }
            Target::New => {
                let started = chats.start_bot_session(bot.id, Uuid::new_v4())?;
                (
                    started.session_id,
                    format!("{} Chat", bot.role.name),
                    false,
                    started.created,
                    None,
                )
            }
            Target::Existing {
                session,
                title,
                version,
                home,
            } => (session, title, home, false, Some(version)),
        };
        let chat = chats.info(session)?;
        if chat.cwd != bot.cwd || chat.provider != bot.provider {
            return Err(io::Error::other(
                "The original conversation is no longer available in this folder.",
            ));
        }
        if fresh
            && bot.provider != Provider::OpenCode
            && let Some(mode) = self.settings.bots.permission.mode()
            && ruca_sessions::chat::options::permissions(bot.provider).contains(&mode)
        {
            chats.set_permission(session, Some(mode))?;
        }
        // Restoring the target first preserves pins, split membership and
        // unsent content. A same-workspace jump never reloads its editor.
        if self.project.as_ref().is_none_or(|p| p.path != project.path) {
            self.select_project(Some(project), Some(workspace.clone()));
        } else if self.workspace.as_ref() != Some(&workspace) {
            self.select_workspace(workspace.clone());
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return Err(io::Error::other("Ruca could not open the bot’s workspace."));
        }
        let tabs = self
            .benches
            .get_mut(&workspace)
            .ok_or_else(|| io::Error::other("Ruca could not restore the bot’s tabs."))?;
        let tab = Tab::Conversation(session, title);
        if home {
            // An explicit tab rename always wins over our default label.
            tabs.titles
                .entry(tab.key())
                .or_insert_with(|| format!("{} · {HOME_TITLE}", bot.role.name));
        }
        tabs.reveal(tab);
        if home {
            tabs.pin(tabs.front);
        }
        let chat = self
            .conversations
            .entry(session)
            .or_insert_with(|| Chat::of(session));
        if !visit.linked {
            chat.focus_after_resume();
        }
        self.page = Page::Workbench;
        self.scroll_to_current = true;
        self.activity_view = false;
        if let Some(version) = seen {
            // A later completion owns a different revision and must remain
            // unread. A stale acknowledgement never prevents reading a chat.
            if chats.mark_bot_chat_seen(bot.id, session, &version).is_ok()
                && let Some(entry) = self
                    .bot_list
                    .rows
                    .iter_mut()
                    .find(|row| row.bot.id == bot.id)
                    .and_then(|row| {
                        row.entries
                            .iter_mut()
                            .find(|e| e.session_id == session && e.version == version)
                    })
            {
                entry.unseen = false;
            }
        }
        self.bot_list.invalidate();
        Ok(())
    }
}
