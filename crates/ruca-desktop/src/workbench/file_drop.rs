//! Internal file drags are scoped to the original checkout. Claim a single
//! target during layout, then deliver after every dialog has had a chance
//! to intercept the gesture. No synthetic clipboard or OS file events.
use super::{
    Desktop, Page, Path, PathBuf, Tab, Uuid, egui,
    note_pictures::{self, Picture},
    theme,
};
use crate::{explorer::copy::DragRows, right_sidebar::Activity, tabs::Tabs};
use egui::{Context, DragAndDrop, Event, Id, Key, PointerButton, Rect, Response, Sense, Ui};
use std::{io, sync::Arc};

struct Drag<Rows = DragRows> {
    workspace: PathBuf,
    panel: Activity,
    rows: Rows,
}

#[derive(Clone)]
enum Target {
    Move(PathBuf),
    Editor {
        index: usize,
        key: Option<String>,
        second: bool,
    },
    Pane(Uuid),
    Composer {
        owner: Id,
        input: Id,
    },
    /// The message held for the workspace being created, or for the open one's setup.
    NewWorkspace {
        waiting: bool,
    },
    /// A page's file input or drop zone, which the page itself finds under the pointer.
    #[cfg(target_os = "macos")]
    Page {
        index: usize,
        key: String,
    },
}

#[derive(Clone)]
struct Pending {
    layer: egui::LayerId,
    drag: Arc<Drag>,
    target: Target,
}

fn pending() -> Id {
    Id::new("internal-file-drop")
}

/// The browser tab the files are held over in this frame.
#[cfg(target_os = "macos")]
fn held() -> Id {
    Id::new("internal-file-over-page")
}

/// Whether what is dragged can still be dropped: nothing covers the window or ended the drag.
pub(super) fn active(ctx: &Context) -> bool {
    ctx.memory(|m| m.top_modal_layer().is_none())
        && !egui::Popup::is_any_open(ctx)
        && ctx.input(|i| {
            i.focused
                && !i.viewport().close_requested()
                && (i.pointer.primary_down() || i.pointer.primary_released())
                && i.pointer.latest_pos().is_some()
                && i.raw.dropped_files.is_empty()
                && !i.raw.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::PointerGone
                            | Event::WindowFocused(false)
                            | Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                ..
                            }
                            | Event::PointerButton {
                                button: PointerButton::Secondary,
                                pressed: true,
                                ..
                            }
                    )
                })
        })
}

/// Source Control drags one working path, independent of bulk staging.
/// Explorer drags its selection in selection order if it included the row.
pub(crate) fn row(
    response: Response,
    workspace: &Path,
    path: &Path,
    selected: Option<&[PathBuf]>,
) -> Response {
    let response = response.interact(Sense::click_and_drag());
    if response.drag_started_by(PointerButton::Primary) && active(&response.ctx) {
        let one = [path.to_owned()];
        let paths = selected
            .filter(|items| items.iter().any(|p| p == path))
            .unwrap_or(&one);
        response.dnd_set_drag_payload(Drag {
            workspace: workspace.to_owned(),
            rows: paths.to_vec(),
            panel: if selected.is_some() {
                Activity::Explorer
            } else {
                Activity::SourceControl
            },
        });
    }
    response
}

fn offer(ui: &Ui, rect: Rect, workspace: &Path, target: Target) {
    let Some(drag) = DragAndDrop::payload::<Drag>(ui.ctx()) else {
        return;
    };
    let area = rect.intersect(ui.clip_rect());
    if drag.workspace != workspace
        || !ui.is_enabled()
        || !area.is_positive()
        || !ui.rect_contains_pointer(area)
        || !active(ui.ctx())
    {
        return;
    }
    if let Target::Move(folder) = &target
        && (drag.panel != Activity::Explorer || drag.rows.includes(folder))
    {
        return;
    }
    if ui.input(|i| i.pointer.primary_released()) {
        DragAndDrop::clear_payload(ui.ctx());
        let layer = ui.layer_id();
        ui.data_mut(|d| {
            d.insert_temp(
                pending(),
                Some(Pending {
                    drag,
                    target,
                    layer,
                }),
            )
        });
        ui.ctx().request_repaint();
        return;
    }
    #[cfg(target_os = "macos")]
    if let Target::Page { key, .. } = target {
        // The page is a view above all that egui paints, and marks its own drop zones.
        ui.data_mut(|d| d.insert_temp(held(), key));
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        return;
    }
    mark(ui, area);
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
}

/// Shows that a drop goes to `area`.
pub(crate) fn mark(ui: &Ui, area: Rect) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        ui.id().with("file-drop"),
    ));
    let ring = theme::palette(ui.ctx()).ring;
    painter.rect(
        area.shrink(2.),
        4.,
        ring.gamma_multiply(0.10),
        (2., ring),
        egui::StrokeKind::Inside,
    );
}

/// Where rows of this workspace's tree are dragged over the list in `ui`.
pub(crate) fn over_tree(ui: &Ui, workspace: &Path) -> Option<egui::Pos2> {
    let drag = DragAndDrop::payload::<Drag>(ui.ctx())?;
    let here = drag.workspace == workspace
        && drag.panel == Activity::Explorer
        && active(ui.ctx())
        && ui.rect_contains_pointer(ui.clip_rect());
    ui.ctx().pointer_latest_pos().filter(|_| here)
}

/// Whether `path` is among the rows that are dragged.
pub(crate) fn drags(ctx: &Context, path: &Path) -> bool {
    DragAndDrop::payload::<Drag>(ctx).is_some_and(|drag| drag.rows.includes(path))
}

pub(crate) fn folder(ui: &Ui, rect: Rect, workspace: &Path, folder: &Path) {
    if DragAndDrop::has_payload_of_type::<Drag>(ui.ctx()) {
        offer(ui, rect, workspace, Target::Move(folder.to_owned()));
    }
}

pub(crate) fn terminal(ui: &Ui, rect: Rect, workspace: &Path, pane: Uuid) {
    offer(ui, rect, workspace, Target::Pane(pane));
}

pub(crate) fn composer(ui: &Ui, area: Rect, workspace: &Path, input: Id, owner: Id) {
    offer(ui, area, workspace, Target::Composer { input, owner });
}

pub(crate) fn new_workspace(ui: &Ui, area: Rect, workspace: &Path, waiting: bool) {
    offer(ui, area, workspace, Target::NewWorkspace { waiting });
}

pub(super) fn focus_editor(ui: &Ui, id: Id, preview: bool) {
    let shown = ui.data_mut(|d| d.remove_temp::<u64>(id.with("dropped-file")));
    if shown.is_some_and(|frame| ui.ctx().cumulative_frame_nr().saturating_sub(frame) <= 1)
        && ui.memory(|m| m.top_modal_layer().is_none())
    {
        super::changes_mode::focus(ui.ctx(), id, preview);
    }
}

fn visible(tabs: &Tabs) -> [Option<usize>; 2] {
    tabs.group_fronts()
        .map_or([Some(tabs.front), tabs.beside()], |(a, b)| {
            [Some(a), Some(b)]
        })
}

/// Show Beside renders a second editor before it has its own tab strip.
fn secondary_editor(tabs: &Tabs, index: usize) -> bool {
    tabs.in_group(index) || (tabs.group.is_none() && tabs.beside() == Some(index))
}

impl Desktop {
    pub(super) fn offer_editor_drop(&self, ui: &Ui, area: Rect, workspace: &Path, index: usize) {
        if !DragAndDrop::has_payload_of_type::<Drag>(ui.ctx()) {
            return;
        }
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        let tab = tabs.list.get(index);
        #[cfg(target_os = "macos")]
        if let Some(tab) = tab
            && let Some(page) = match tab {
                Tab::Browser => Some(&self.browser),
                Tab::BrowserPage(id) => tabs.browser_pages.get(*id),
                _ => None,
            }
            && let Some(shown) = page.page.shown()
        {
            let key = tab.key();
            offer(ui, shown, workspace, Target::Page { index, key });
        }
        if matches!(
            tab,
            None | Some(
                Tab::File(_)
                    | Tab::Image(_)
                    | Tab::Changes
                    | Tab::Diff(_)
                    | Tab::CommitDiff(_)
                    | Tab::Conflicts
            )
        ) {
            offer(
                ui,
                area,
                workspace,
                Target::Editor {
                    index,
                    key: tab.map(Tab::key),
                    second: secondary_editor(tabs, index),
                },
            );
        }
    }

    fn accepts_drag<Rows>(&self, ctx: &Context, drag: &Drag<Rows>) -> bool {
        active(ctx)
            && self.workspace.as_ref() == Some(&drag.workspace)
            && self.page == Page::Workbench
            && self.right_sidebar_open
            && self.activity == drag.panel
            && self.next.is_none()
            && self.prompt.is_none()
            && self.form.is_none()
            && self.closing.is_none()
            && self.quick_open.is_none()
            && self.palette.is_none()
            && self.open_failed.is_none()
            && self.markdown_dialog.is_none()
            && self.agent_launch.is_none()
            && self.agent_fork.is_none()
            && self.native_picker.is_none()
            && self.plus_target.is_none()
            && !self.disk_change.comparing()
            && !self.file_copy.pasting()
    }

    pub(crate) fn finish_file_drop(&mut self, ctx: &Context) {
        // The Source Control renderer has a workspace name but no file
        // capability. Pin its rows through the very same Explorer as a tree
        // drag, before any destination can accept them.
        if let Some(start) = DragAndDrop::payload::<Drag<Vec<PathBuf>>>(ctx) {
            DragAndDrop::clear_payload(ctx);
            if self.accepts_drag(ctx, &start)
                && let Some(explorer) = &self.explorer
            {
                match DragRows::capture(explorer, &start.workspace, &start.rows) {
                    Ok(rows) => DragAndDrop::set_payload(
                        ctx,
                        Drag {
                            workspace: start.workspace.clone(),
                            panel: start.panel,
                            rows,
                        },
                    ),
                    Err(error) => {
                        crate::toast::info(ctx, format!("Could not drag the selection. {error}"))
                    }
                }
            }
            return;
        }
        let request = ctx
            .data_mut(|d| d.remove_temp::<Option<Pending>>(pending()))
            .flatten();
        if let Some(request) = request {
            let current = ctx
                .pointer_latest_pos()
                .and_then(|pos| ctx.layer_id_at(pos));
            if current == Some(request.layer)
                && self.accepts_drag(ctx, &request.drag)
                && let Err(error) = self.deliver_drop(ctx, &request.drag, request.target)
            {
                crate::toast::info(ctx, format!("Could not drop the selection. {error}"));
            }
        } else {
            let drag = DragAndDrop::payload::<Drag>(ctx);
            let accepted = drag.filter(|drag| self.accepts_drag(ctx, drag));
            if accepted.is_none() && DragAndDrop::has_payload_of_type::<Drag>(ctx) {
                DragAndDrop::clear_payload(ctx);
            }
            #[cfg(target_os = "macos")]
            self.hold_over_pages(ctx, accepted.as_deref());
        }
    }

    /// Tells each page in view whether files are held over it.
    #[cfg(target_os = "macos")]
    fn hold_over_pages(&mut self, ctx: &Context, drag: Option<&Drag>) {
        let key = ctx.data_mut(|d| d.remove_temp::<String>(held()));
        let Some(tabs) = self
            .workspace
            .as_ref()
            .and_then(|w| self.benches.get_mut(w))
        else {
            return;
        };
        for index in visible(tabs).into_iter().flatten() {
            let Some(tab) = tabs.list.get(index) else {
                continue;
            };
            let over = drag.filter(|_| key.as_ref() == Some(&tab.key()));
            let page = match tab {
                Tab::Browser => &mut self.browser,
                Tab::BrowserPage(id) => tabs.browser_pages.open(*id),
                _ => continue,
            };
            page.page.drag_over(ctx, over.map(|drag| drag.rows.files()));
        }
    }

    fn deliver_drop(&mut self, ctx: &Context, drag: &Drag, target: Target) -> io::Result<()> {
        let workspace = drag.workspace.as_path();
        let Some(explorer) = &self.explorer else {
            return Ok(());
        };
        let folder = match &target {
            Target::Move(folder) => Some(folder.as_path()),
            _ => None,
        };
        let keep_descendants = !matches!(target, Target::Move(_) | Target::Pane(_));
        let rows = drag
            .rows
            .resolve(explorer, workspace, keep_descendants, folder)?;
        if let Target::Move(folder) = target {
            for (path, _) in rows {
                if path.parent() != Some(&folder) {
                    self.move_dragged(workspace.to_owned(), path, &folder)?;
                }
            }
            self.tree_keys = true;
            ctx.memory_mut(|m| m.request_focus(self.search.tree_id()));
            return Ok(());
        }
        let pane = matches!(target, Target::Pane(_));
        let mut files = rows
            .into_iter()
            .filter_map(|(path, dir)| (pane || !dir).then_some(path))
            .collect::<Vec<_>>();
        if files.is_empty() {
            return Err(io::Error::other("Choose a regular file."));
        }
        if let Target::NewWorkspace { waiting } = target {
            self.drop_on_new_workspace(workspace, waiting, files)?;
            ctx.request_repaint();
            return Ok(());
        }
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return Ok(());
        };
        let indices = visible(tabs);
        match target {
            Target::Editor { index, key, second } => {
                if !indices.contains(&Some(index))
                    || tabs.list.get(index).map(Tab::key) != key
                    || secondary_editor(tabs, index) != second
                {
                    return Ok(());
                }
                if let Some(Tab::File(note)) = tabs.list.get(index)
                    && super::is_markdown(note)
                    && !self.previews.contains(note)
                    && explorer
                        .documents
                        .iter()
                        .any(|doc| doc.path == *note && !doc.read_only)
                {
                    // Its editor takes pictures, as when they are dropped from another app.
                    let (note, id) = (note.clone(), tabs.editor_id(workspace, note));
                    let pictures: Vec<_> = files
                        .extract_if(.., |path| note_pictures::accepts(path))
                        .map(|path| Picture::File(workspace.join(path)))
                        .collect();
                    if !pictures.is_empty() {
                        let field = id.with("source");
                        if tabs.group.is_some() {
                            tabs.focus(index);
                        }
                        self.give_pictures(ctx, &note, field, pictures, false);
                        ctx.memory_mut(|m| m.request_focus(field));
                    }
                    if files.is_empty() {
                        return Ok(());
                    }
                }
                let Some(tabs) = self.benches.get(workspace) else {
                    return Ok(());
                };
                // Reopening the existing secondary tab must not collapse
                // Show Beside, even when dropped over the other half.
                let beside = match tabs.beside().and_then(|i| tabs.list.get(i)) {
                    Some(Tab::File(path) | Tab::Image(path)) if tabs.group.is_none() => {
                        Some(path.clone())
                    }
                    _ => None,
                };
                // Never let one dropped file replace another's preview.
                for path in files {
                    let right = second || beside.as_ref() == Some(&path);
                    self.open_document_in_group(path, right, false, false);
                    if self.open_failed.is_some() || self.error.is_some() {
                        return Ok(());
                    }
                }
                if let Some(Tab::File(file)) = self.benches[workspace].front() {
                    // The editor widget first exists on the following frame.
                    let id = self.benches[workspace].editor_id(workspace, file);
                    let frame = ctx.cumulative_frame_nr();
                    ctx.data_mut(|d| d.insert_temp(id.with("dropped-file"), frame));
                }
            }
            Target::Pane(id) => {
                let Some(index) = indices
                    .into_iter()
                    .flatten()
                    .find(|&i| tabs.list.get(i).is_some_and(|tab| tab.has_session(id)))
                else {
                    return Ok(());
                };
                let Some(Tab::Terminal(split)) = tabs.list.get_mut(index) else {
                    return Ok(());
                };
                let mut panes = split.leaves_mut();
                if panes.iter().any(|p| p.expanded && p.id() != id) {
                    return Ok(());
                }
                let Some(pane) = panes
                    .iter_mut()
                    .find(|p| p.id() == id && !p.ended && !p.chat_visible())
                else {
                    return Ok(());
                };
                pane.paste_paths(workspace, &files)?;
                let input = pane.input_id();
                for other in panes {
                    let selected = other.id() == id;
                    other.last_active = selected;
                    other.focused = selected;
                    if selected {
                        other.grab_focus()
                    } else {
                        other.defer_focus()
                    }
                }
                if tabs.group.is_some() {
                    tabs.focus(index);
                }
                ctx.memory_mut(|m| m.request_focus(input));
            }
            Target::Composer { owner, input } => {
                let destination = indices.into_iter().flatten().find(|&index| {
                    if let Some(Tab::Room(_, id, _)) = tabs.list.get(index) {
                        return self.bot_list.rooms.get_mut(id).is_some_and(|room| {
                            room.accept_file_drop(workspace, input, owner, &files)
                        });
                    }
                    let chat = match tabs.list.get(index) {
                        Some(Tab::Chat) => self.chat_panes.get_mut(workspace),
                        Some(Tab::Draft(id)) => tabs.chat_drafts.get_mut(id),
                        Some(Tab::Conversation(id, _)) => self.conversations.get_mut(id),
                        _ => None,
                    };
                    chat.is_some_and(|chat| chat.accept_file_drop(workspace, input, owner, &files))
                });
                let Some(index) = destination else {
                    return Ok(());
                };
                if tabs.group.is_some() {
                    tabs.focus(index);
                }
                ctx.memory_mut(|m| m.request_focus(input));
            }
            #[cfg(target_os = "macos")]
            Target::Page { index, key } => {
                if !indices.contains(&Some(index))
                    || tabs.list.get(index).map(Tab::key) != Some(key)
                {
                    return Ok(());
                }
                let page = match &tabs.list[index] {
                    Tab::Browser => &mut self.browser,
                    Tab::BrowserPage(id) => tabs.browser_pages.open(*id),
                    _ => return Ok(()),
                };
                page.page
                    .drop_files(ctx, explorer.root.try_clone()?, files)?;
                if tabs.group.is_some() {
                    tabs.focus(index);
                }
            }
            Target::Move(_) | Target::NewWorkspace { .. } => unreachable!(),
        }
        self.tree_keys = false;
        ctx.request_repaint();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
