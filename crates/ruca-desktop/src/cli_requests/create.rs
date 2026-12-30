//! `ruca terminal create`: a tab whose program an agent or a script started. It never comes to the
//! front, and its name says what runs in it.

use super::{Found, TITLE_LIMIT, pane_title, project_of};
use crate::{
    Desktop, Tab, chat::hidden, egui, job::Job, split::Split, state::SavedTab, terminal::Terminal,
    terminal::shell_word,
};
use ruca_sessions::{
    chat::shell_env,
    desktop::{Done, Listed, Reply},
};
use ruca_workspace::{Project, canonical_path};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// A program that runs already, for its tab.
pub(super) struct Created {
    project: Project,
    workspace: PathBuf,
    terminal: Terminal,
    name: Option<String>,
    beside: Option<(ruca_sessions::Uuid, bool)>,
}

/// What the tab is called. The command stands first, as a tab shows some thirty letters: the title
/// is the caller's word only, and the user has not seen what was started.
fn name(title: Option<&str>, argv: &[OsString]) -> Option<String> {
    let plain = |text: &str| {
        let text = hidden::reveal(text);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let title = title.map(plain).filter(|title| !title.is_empty());
    if argv.is_empty() {
        return title;
    }
    let words = argv.iter().map(|word| {
        shell_word(Path::new(word)).unwrap_or_else(|| word.to_string_lossy().into_owned())
    });
    let mut command = plain(&words.collect::<Vec<_>>().join(" "));
    if let Some((end, _)) = command.char_indices().nth(TITLE_LIMIT) {
        command.truncate(end);
        command.push('…');
    }
    Some(match title {
        Some(title) => format!("{command} ({title})"),
        None => command,
    })
}

impl Desktop {
    /// Look the workspace up and start the program there, as this window starts its own: the
    /// arguments go to it one by one, through no shell. Agents ask whether they trust the folder.
    pub(super) fn create_from_cli(
        &self,
        ctx: &egui::Context,
        worktree: PathBuf,
        title: Option<String>,
        argv: Vec<OsString>,
        beside: Option<(ruca_sessions::Uuid, bool)>,
    ) -> Result<Job<Found>, String> {
        if let Some((id, _)) = beside
            && !self
                .terminals_of(&worktree)
                .iter()
                .any(|listed| listed.id == id)
        {
            return Err("The pane to split is not in that workspace.".into());
        }
        let title = title.as_deref().map(pane_title).transpose()?;
        let name = name(title, &argv);
        let shell = argv.is_empty();
        let argv = if shell {
            self.configured_shell()?
        } else {
            argv
        };
        let (store, sessions) = (self.store.clone(), self.sessions.clone());
        let rows = self.settings.scrollback_rows;
        Ok(Job::start(ctx, move || {
            let workspace = canonical_path(&worktree)?;
            let project = project_of(&store, &workspace)?;
            let argv = if shell {
                crate::login_path::shell(argv, &workspace)?
            } else {
                // The worker gets the PATH that is known when it starts.
                shell_env::settle();
                argv
            };
            let terminal = Terminal::open(&sessions, &workspace, &workspace, &argv, &[], rows)?;
            Ok(Found::Created(Box::new(Created {
                project,
                workspace,
                terminal,
                name,
                beside,
            })))
        }))
    }

    pub(super) fn show_created(&mut self, created: Created) -> Reply {
        let Created {
            project,
            workspace,
            mut terminal,
            name,
            beside,
        } = created;
        let id = terminal.id();
        if self.deletes(&workspace) {
            let _ = terminal.stop();
            return Err("This workspace is being deleted.".to_owned());
        }
        self.know(&project);
        // Nothing is named after what was not the user's own request.
        terminal.forget_work();
        terminal.defer_focus();
        terminal.name = name;
        self.fill_all_now();
        // A strip read can find this session before its launch job returns.
        // Remove just that provisional tab if the split can still be made.
        if let Some((target, _)) = beside
            && target != id
            && let Some(tabs) = self.benches.get_mut(&workspace)
            && tabs.list.iter().any(|tab| tab.has_session(target))
            && let Some(place) = tabs
                .list
                .iter()
                .position(|tab| matches!(tab, Tab::Terminal(Split::Leaf(pane)) if pane.id() == id))
            && let Some(mut found) = tabs.remove_pane(place, id)
        {
            found.complete_cli_launch(terminal);
            found.defer_focus();
            terminal = found;
        }
        let mut split = false;
        if let Some(shown) = self.terminal_from_cli(&workspace, id) {
            // Keep a discovered tab if its target closed, or the user already grouped it.
            shown.complete_cli_launch(terminal);
        } else if let Some(tabs) = self.benches.get_mut(&workspace) {
            if let Some((target, down)) = beside
                && let Some(at) = tabs.list.iter().position(|tab| tab.has_session(target))
                && matches!(tabs.list[at], Tab::Terminal(_))
            {
                let key = tabs.list[at].key();
                let Tab::Terminal(tree) = std::mem::replace(&mut tabs.list[at], Tab::NewSession)
                else {
                    unreachable!()
                };
                let (mut tree, unused) = tree.insert(&|pane| pane.id() == target, down, terminal);
                for pane in tree.leaves_mut() {
                    pane.expanded = false;
                }
                tabs.list[at] = Tab::Terminal(tree);
                tabs.remap_key(&key, &tabs.list[at].key());
                if let Some(terminal) = unused {
                    tabs.insert_behind(Tab::Terminal(Split::Leaf(terminal)));
                } else {
                    split = true;
                }
            } else {
                tabs.insert_behind(Tab::Terminal(Split::Leaf(terminal)));
            }
            tabs.asleep = false;
        } else {
            if let Some(name) = terminal.name {
                self.saved.pane_names.insert(id, name);
            }
            if let Some((target,down)) = beside
                && let Some(key) = self.saved.workspace_key(&workspace).map(str::to_owned)
                && let Some(strip) = self.saved.workspaces.get_mut(&key)
                && let Some(SavedTab::Terminal(tree)) = strip.tabs.iter_mut().find(|tab| matches!(tab,SavedTab::Terminal(tree) if tree.leaves().contains(&&target)))
            {
                let old = std::mem::replace(tree, Split::Leaf(id));
                *tree = old.insert(&|other| *other==target,down,id).0;
                split=true;
            }
            // A tab can close while its new program starts. Keep it available on its own.
            if !split {
                self.save_tab(&workspace, SavedTab::Terminal(Split::Leaf(id)))
                    .map_err(|e| {
                        format!("Terminal {id} runs, but its tab could not be saved: {e}")
                    })?;
            }
            if let Some(key) = self.saved.workspace_key(&workspace).map(str::to_owned)
                && let Some(strip) = self.saved.workspaces.get_mut(&key)
            {
                strip.asleep = false;
            }
        }
        self.history.refresh();
        Ok(Done {
            message: if beside.is_some() && !split {
                format!("The original pane changed. Started terminal {id} in a separate tab.")
            } else {
                format!("Started terminal {id} in {}.", workspace.display())
            },
            terminal: Some(id),
            ..Default::default()
        })
    }

    /// The terminals in the tabs of a workspace, also of one that this window has not opened.
    pub(super) fn terminals_of(&self, workspace: &Path) -> Vec<Listed> {
        if let Some(tabs) = self.benches.get(workspace) {
            let panes = tabs.terminals().flat_map(Split::leaves);
            return panes
                .map(|pane| Listed {
                    id: pane.id(),
                    title: Some(pane.tab_name().0),
                })
                .collect();
        }
        let strip = self.saved.workspace_tabs(workspace);
        let tabs = strip.into_iter().flat_map(|strip| &strip.tabs);
        let panes = tabs.filter_map(|tab| match tab {
            SavedTab::Terminal(split) => Some(split.leaves()),
            _ => None,
        });
        panes
            .flatten()
            .map(|id| Listed {
                id: *id,
                title: self.saved.pane_names.get(id).cloned(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
