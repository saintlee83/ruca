//! egui hands every widget the entire frame's events. If input is batched
//! around a tab shortcut, let the original field finish the prefix first.
//! Deliver the command and its keyboard suffix on the next paint only.
use super::{Command, Desktop, Page, PathBuf, Tab, egui, go_to_line};
use egui::{Context, Event, Id};

/// Last composition transition and whether this pass carries a commit.
/// Plain typing can resume after a cancellation without a Disabled event.
pub(crate) fn composition(ctx: &Context) -> (Option<bool>, bool) {
    let mut marked = None;
    let mut commit = false;
    ctx.input(|i| {
        for event in &i.events {
            match event {
                Event::Ime(egui::ImeEvent::Preedit(text)) if !text.is_empty() => {
                    marked = Some(true)
                }
                Event::Ime(egui::ImeEvent::Commit(_)) => {
                    commit = true;
                    marked = Some(false);
                }
                Event::Ime(egui::ImeEvent::Disabled)
                | Event::Text(_)
                | Event::Paste(_)
                | Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } => marked = Some(false),
                _ => {}
            }
        }
    });
    (marked, commit)
}

pub(crate) struct QueuedSwitch {
    workspace: PathBuf,
    tab: String,
    owner: Id,
    command: Command,
    tail: Vec<Event>,
}

impl QueuedSwitch {
    pub(super) fn resume(mut self, app: &mut Desktop, ctx: &Context) -> bool {
        if app.page != Page::Workbench
            || app.workspace.as_ref() != Some(&self.workspace)
            || app.front_tab().is_none_or(|tab| tab.key() != self.tab)
            || ctx.memory(|m| m.focused().is_some_and(|id| id != self.owner))
            || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| !i.focused || i.pointer.any_pressed())
        {
            return false;
        }
        ctx.input_mut(|input| {
            self.tail.append(&mut input.events);
            input.events = self.tail;
        });
        app.run_command(ctx, self.command);
        true
    }
}

impl Desktop {
    // Capture the actual owner before a shortcut or strip press can unmount
    // a file editor, a composer or one of their auxiliary controls.
    pub(crate) fn observe_tab_ime(&mut self, ctx: &Context) {
        if self.page != Page::Workbench || !ctx.input(|i| i.focused) {
            self.tab_ime_owner = None;
        } else if let Some(marked) = composition(ctx).0 {
            self.tab_ime_owner = if marked {
                ctx.memory(|m| m.focused())
            } else {
                None
            };
        }
    }

    pub(super) fn departing_input(&self) -> Option<Id> {
        self.tab_ime_owner
            .filter(|id| self.owns_tab_input(*id))
            .or_else(|| self.tab_content_input())
    }

    pub(super) fn owns_tab_input(&self, id: egui::Id) -> bool {
        let input = self.tab_content_input();
        if input == Some(id) {
            return true;
        }
        match self.front_tab() {
            Some(Tab::Browser) => self
                .browser
                .address_input
                .is_some_and(|field| field == id || field.with("page-find") == id),
            Some(Tab::BrowserPage(page)) => self
                .workspace
                .as_ref()
                .and_then(|path| self.benches.get(path))
                .and_then(|tabs| tabs.browser_pages.address_input(*page))
                .is_some_and(|field| field == id || field.with("page-find") == id),
            Some(tab) if tab.kind() == Tab::Chat.kind() => {
                input.is_some_and(|composer| composer.with("chat-find") == id)
            }
            _ => false,
        }
    }

    pub(super) fn finish_input_first(
        &mut self,
        ctx: &Context,
        command: Command,
        at: usize,
    ) -> bool {
        if at == 0
            || self.page != Page::Workbench
            || !matches!(
                command,
                Command::SelectTab(_)
                    | Command::NextTab
                    | Command::PreviousTab
                    | Command::NextTerminal
                    | Command::PreviousTerminal
                    | Command::NextSameType
                    | Command::PreviousSameType
                    | Command::ReopenClosedTab
                    | Command::CloseTab
                    | Command::CloseAllTabs
                    // These move the keyboard, or read what is selected.
                    | Command::Find
                    | Command::ReplaceInEditor
                    | Command::CopyContext
                    | Command::GoToDefinition
                    | Command::SymbolBack
            )
        {
            return false;
        }
        let (Some(workspace), Some(tab), Some(owner)) = (
            &self.workspace,
            self.front_tab(),
            ctx.memory(|m| m.focused()),
        ) else {
            return false;
        };
        let find = (self.front_editor()).is_some_and(|(_, id)| go_to_line::in_find(ctx, id));
        if !(find || self.owns_tab_input(owner)) || egui::TextEdit::load_state(ctx, owner).is_none()
        {
            return false;
        }
        let Some(tail) = ctx.input_mut(|input| {
            if !input.events[..at].iter().any(|event| {
                matches!(
                    event,
                    Event::Text(_)
                        | Event::Paste(_)
                        | Event::Cut
                        | Event::Copy
                        | Event::Ime(_)
                        | Event::Key { pressed: true, .. }
                )
            }) {
                return None;
            }
            let mut keys = Vec::new();
            for event in input.events.split_off(at) {
                if matches!(
                    event,
                    Event::Key { .. }
                        | Event::Text(_)
                        | Event::Paste(_)
                        | Event::Copy
                        | Event::Cut
                        | Event::Ime(_)
                ) {
                    keys.push(event);
                } else {
                    input.events.push(event);
                }
            }
            Some(keys)
        }) else {
            return false;
        };
        self.queued_tab_switch = Some(QueuedSwitch {
            workspace: workspace.clone(),
            tab: tab.key(),
            owner,
            command,
            tail,
        });
        ctx.request_repaint();
        true
    }
}
