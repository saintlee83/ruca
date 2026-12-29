//! Mirror the window-level agent indicator in the OS task switcher.
//! Only the application name and status leave the workbench.
use super::{Chat, Desktop, Tab, Uuid};
use crate::{egui, split::Split, terminal::Terminal};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialOrd, Ord, PartialEq, Eq, Default)]
enum Level {
    #[default]
    Idle,
    Working,
    Attention,
}

impl Level {
    fn title(self) -> &'static str {
        match self {
            Self::Idle => "Ruca",
            Self::Working => "◌ Ruca",
            Self::Attention => "● Ruca",
        }
    }

    fn terminal(split: &Split<Terminal>) -> Self {
        match split {
            Split::Branch { first, second, .. } => {
                Self::terminal(first).max(Self::terminal(second))
            }
            Split::Leaf(pane) => {
                // Ordinary shells, successful completions and manually
                // marked unread items do not signal an agent request.
                if pane.ended
                    || !(pane.working || pane.needs_you())
                    || pane.running_agent().is_none()
                {
                    Self::Idle
                } else if pane.needs_you() {
                    Self::Attention
                } else {
                    Self::Working
                }
            }
        }
    }
}

impl Desktop {
    fn chat_level(&self, path: &Path, id: Uuid) -> Level {
        let Some(row) = self
            .inbox
            .native
            .rows
            .get(&id)
            .filter(|entry| entry.workspace == path && entry.snapshot.turn.is_some())
        else {
            return Level::Idle;
        };
        // A turn that waits for an answer still counts as running.
        if row.snapshot.asking {
            Level::Attention
        } else if row.working() {
            Level::Working
        } else if row.unseen && row.snapshot.state != "completed" {
            Level::Attention
        } else {
            Level::Idle
        }
    }

    pub(crate) fn sync_window_title(&self, ctx: &egui::Context) {
        if ctx.viewport_id() != egui::ViewportId::ROOT {
            return;
        }
        let mut level = Level::Idle;
        // Follow actual tabs in every workspace. Rows may be stale while
        // an activity poll is in flight, or hidden by a sidebar filter.
        'all: for (path, tabs) in &self.benches {
            for tab in &tabs.list {
                let next = match tab {
                    Tab::Terminal(split) => Level::terminal(split),
                    Tab::Conversation(id, _) => self.chat_level(path, *id),
                    Tab::Chat => self
                        .chat_panes
                        .get(path)
                        .and_then(Chat::conversation)
                        .map_or(Level::Idle, |id| self.chat_level(path, id)),
                    _ => continue,
                };
                level = level.max(next);
                if level == Level::Attention {
                    break 'all;
                }
            }
        }
        for (.., row) in self.unopened_agents() {
            level = level.max(match row.status {
                "Needs attention" => Level::Attention,
                "Working" => Level::Working,
                _ => Level::Idle,
            });
        }
        let key = egui::Id::new("ruca-agent-window-level");
        let changed = ctx.data_mut(|data| {
            if data.get_temp::<Level>(key) == Some(level) {
                return false;
            }
            data.insert_temp(key, level);
            true
        });
        if changed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(level.title().to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Snapshot;
    use super::*;
    use crate::{Page, tabs::Tabs};
    use std::{io, path::PathBuf};

    fn published(app: &Desktop, ctx: &egui::Context) -> Vec<String> {
        let out = ctx.run(Default::default(), |ctx| app.sync_window_title(ctx));
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::ViewportCommand::Title(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn row(id: Uuid, path: &Path, state: &str, n: u64) -> (Uuid, PathBuf, Snapshot) {
        (
            id,
            path.to_owned(),
            Snapshot {
                terminal: None,
                cwd: path.to_owned(),
                provider: "codex",
                turn: Some(n),
                state: state.to_owned(),
                asking: false,
                created_ms: None,
                finished_ms: None,
            },
        )
    }

    #[test]
    fn window_title_tracks_open_chat_owners_without_publishing_paths_or_messages() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let app = h.state_mut();
        let a = app.workspace.clone().unwrap();
        let b = root.path().join("private-folder");
        let work = Uuid::new_v4();
        let error = Uuid::new_v4();
        let ctx = egui::Context::default();
        let label = "private thread title".to_owned();
        app.benches.insert(
            a.clone(),
            Tabs::new(vec![Tab::Conversation(work, label.clone())], 0),
        );
        app.benches.insert(
            b.clone(),
            Tabs::new(vec![Tab::Conversation(error, label)], 0),
        );
        let update = |app: &mut Desktop, state, turn| {
            app.inbox.native.accept(
                vec![row(work, &a, "running", 1), row(error, &b, state, turn)],
                None,
            )
        };
        assert_eq!(published(app, &ctx), ["Ruca"]);
        update(app, "running", 1);
        assert_eq!(published(app, &ctx), ["◌ Ruca"]);
        app.page = Page::Settings;
        assert!(published(app, &ctx).is_empty());
        update(app, "failed", 1);
        assert_eq!(published(app, &ctx), ["● Ruca"]);
        app.inbox.native.read(error);
        assert_eq!(published(app, &ctx), ["◌ Ruca"]);
        update(app, "failed", 2);
        assert_eq!(published(app, &ctx), ["● Ruca"]);
        update(app, "running", 3);
        assert_eq!(published(app, &ctx), ["◌ Ruca"]);
        let mut asking = row(error, &b, "running", 3);
        asking.2.asking = true;
        app.inbox
            .native
            .accept(vec![row(work, &a, "running", 1), asking], None);
        assert_eq!(published(app, &ctx), ["● Ruca"]);
        // A closed or moved tab cannot retain the old owner's warning.
        app.benches.remove(&b);
        app.benches
            .get_mut(&a)
            .unwrap()
            .list
            .push(Tab::Conversation(error, "other".into()));
        assert_eq!(published(app, &ctx), ["◌ Ruca"]);
        app.inbox
            .native
            .accept(vec![row(work, &a, "completed", 1)], None);
        assert_eq!(published(app, &ctx), ["Ruca"]);
        assert!(published(app, &ctx).is_empty());
        Ok(())
    }

    #[test]
    fn window_title_tracks_the_selected_conversation_of_the_history_tab() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let app = h.state_mut();
        let path = app.workspace.clone().unwrap();
        let ctx = egui::Context::default();
        let id = Uuid::new_v4();
        app.benches
            .insert(path.clone(), Tabs::new(vec![Tab::Chat], 0));
        app.chat_panes.insert(path.clone(), Chat::of(id));
        app.inbox
            .native
            .accept(vec![row(id, &path, "running", 1)], None);
        assert_eq!(published(app, &ctx), ["◌ Ruca"]);
        app.chat_panes.get_mut(&path).unwrap().open(Uuid::new_v4());
        assert_eq!(published(app, &ctx), ["Ruca"]);
        Ok(())
    }
}
