//! One native picker per desktop window. The UI records the request; the
//! window presents it on the UI thread, after drawing, with a real parent.
//! In particular, no AppKit runModal loop can re-enter winit during a drag.
use crate::{Desktop, Page, egui, side_room::Side};
use egui::{Context, Id, Response};
use std::{
    future::Future,
    hash::Hash,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Poll, Wake, Waker},
    time::Duration,
};

type Paths = Vec<PathBuf>;
type Selection = Pin<Box<dyn Future<Output = Paths> + Send>>;

#[derive(Clone)]
enum Target {
    Field(Id),
    Import,
    Markdown(PathBuf, bool),
    #[cfg(target_os = "macos")]
    Pdf(Box<crate::markdown::pdf::Source>),
    /// The bytes of a picture that goes into a file.
    Picture(Arc<[u8]>),
    Discard,
}

#[derive(Clone, Copy)]
enum Kind {
    Folder,
    Folders,
    File,
    Files,
    Save,
}

#[derive(Clone)]
struct Request {
    target: Target,
    kind: Kind,
    dialog: rfd::AsyncFileDialog,
}

pub(crate) struct Pending {
    target: Target,
    result: Selection,
    focus: Option<Id>,
}

/// A single slot shared by every control of this egui context. Only the
/// owning control may claim a result and only in the completion frame.
#[derive(Clone, Default)]
enum Slot {
    #[default]
    Idle,
    Requested(Request),
    Waiting {
        owner: Option<Id>,
        seen: bool,
    },
    Ready(Id, Paths),
}

fn slot<R>(ctx: &Context, operation: impl FnOnce(&mut Slot) -> R) -> R {
    ctx.data_mut(|d| operation(d.get_temp_mut_or_default(Id::new("desktop-file-picker"))))
}

fn queue(ctx: &Context, target: Target, kind: Kind, dialog: rfd::AsyncFileDialog) -> bool {
    let accepted = slot(ctx, |slot| {
        if !matches!(slot, Slot::Idle) {
            return false;
        }
        *slot = Slot::Requested(Request {
            target,
            kind,
            dialog,
        });
        true
    });
    if accepted {
        ctx.request_repaint();
    }
    accepted
}

pub(crate) fn project(ctx: &Context, several: bool) -> Option<Id> {
    // Reopening even the same step creates a different form.
    let id = Id::new(ruca_sessions::Uuid::new_v4());
    queue(
        ctx,
        Target::Field(id),
        if several { Kind::Folders } else { Kind::Folder },
        rfd::AsyncFileDialog::new(),
    )
    .then_some(id)
}

pub(crate) fn import(ctx: &Context) {
    queue(
        ctx,
        Target::Import,
        Kind::Folder,
        rfd::AsyncFileDialog::new(),
    );
}

pub(crate) fn markdown(ctx: &Context, workspace: &Path, second: bool) {
    let dialog = rfd::AsyncFileDialog::new()
        .set_directory(workspace)
        .add_filter("Markdown", &["md", "markdown"]);
    queue(
        ctx,
        Target::Markdown(workspace.into(), second),
        Kind::File,
        dialog,
    );
}

pub(crate) fn take(ctx: &Context, id: Id) -> Option<Paths> {
    slot(ctx, |slot| {
        match slot {
            Slot::Waiting {
                owner: Some(owner),
                seen,
            } if *owner == id => *seen = true,
            Slot::Ready(owner, paths) if *owner == id => {
                let result = std::mem::take(paths);
                *slot = Slot::Idle;
                return Some(result);
            }
            _ => {}
        }
        None
    })
}

/// Asks where a Markdown document goes as a PDF.
#[cfg(target_os = "macos")]
pub(crate) fn pdf(ctx: &Context, source: crate::markdown::pdf::Source) {
    let place = source.root.join(&source.path);
    let dialog = rfd::AsyncFileDialog::new()
        .set_directory(place.parent().unwrap_or(&source.root))
        .set_file_name(format!("{}.pdf", source.name()))
        .add_filter("PDF", &["pdf"]);
    queue(ctx, Target::Pdf(Box::new(source)), Kind::Save, dialog);
}

/// Asks where a picture goes that has one of these endings, unless another dialog is open.
pub(crate) fn picture(ctx: &Context, name: String, endings: &[&str], bytes: Arc<[u8]>) -> bool {
    let dialog = rfd::AsyncFileDialog::new()
        .set_file_name(name)
        .add_filter("Image", endings);
    queue(ctx, Target::Picture(bytes), Kind::Save, dialog)
}

pub(crate) fn folder(button: &Response, salt: impl Hash, start: Option<&Path>) -> Option<PathBuf> {
    let id = Id::new(("folder", salt));
    if button.clicked() {
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        queue(&button.ctx, Target::Field(id), Kind::Folder, dialog);
    }
    take(&button.ctx, id)?.pop()
}

pub(crate) fn file(
    ctx: &Context,
    salt: impl Hash,
    clicked: bool,
    filter: Option<(&str, &[&str])>,
) -> Option<PathBuf> {
    let id = Id::new(("file", salt));
    if clicked {
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some((name, types)) = filter {
            dialog = dialog.add_filter(name, types);
        }
        queue(ctx, Target::Field(id), Kind::File, dialog);
    }
    take(ctx, id)?.pop()
}

pub(crate) fn files(button: &Response, field: Id) -> Option<Paths> {
    let id = field.with("choose-chat-files");
    if button.clicked() {
        queue(
            &button.ctx,
            Target::Field(id),
            Kind::Files,
            rfd::AsyncFileDialog::new(),
        );
    }
    take(&button.ctx, id).filter(|v| !v.is_empty())
}

pub(crate) fn images(button: &Response, field: Id, types: &[&str]) -> Option<Paths> {
    let id = field.with("choose-images");
    if button.clicked() {
        queue(
            &button.ctx,
            Target::Field(id),
            Kind::Files,
            rfd::AsyncFileDialog::new().add_filter("Images", types),
        );
    }
    take(&button.ctx, id).filter(|v| !v.is_empty())
}

struct Repaint(Context);
impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

// rfd falls back to a blocking dialog if there's no running AppKit window.
// Do not let it pick an unrelated window or start a nested event loop.
#[cfg(target_os = "macos")]
fn can_present(frame: &eframe::Frame) -> bool {
    use objc2::{MainThreadMarker, class, msg_send, runtime::AnyObject};
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Some(_main) = MainThreadMarker::new() else {
        return false;
    };
    let Ok(handle) = frame.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return false;
    };
    // SAFETY: on the main thread, the borrowed raw window handle points to
    // the live frame's NSView. Both getters return unowned AppKit objects.
    unsafe {
        let view = handle.ns_view.cast::<AnyObject>().as_ref();
        let window: *mut AnyObject = msg_send![view, window];
        if window.is_null() {
            return false;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        !app.is_null() && msg_send![app, isRunning]
    }
}

fn open(
    frame: &eframe::Frame,
    kind: Kind,
    dialog: rfd::AsyncFileDialog,
) -> Result<Selection, &'static str> {
    #[cfg(target_os = "macos")]
    if !can_present(frame) {
        return Err("The window is not ready to open a file chooser. Try again.");
    }
    let dialog = dialog.set_parent(frame);
    Ok(match kind {
        Kind::Folder => one(dialog.pick_folder()),
        Kind::File => one(dialog.pick_file()),
        Kind::Save => one(dialog.save_file()),
        Kind::Files => all(dialog.pick_files()),
        Kind::Folders => all(dialog.pick_folders()),
    })
}

fn one(f: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static) -> Selection {
    Box::pin(async move { f.await.into_iter().map(|f| f.path().to_owned()).collect() })
}

fn all(f: impl Future<Output = Option<Vec<rfd::FileHandle>>> + Send + 'static) -> Selection {
    Box::pin(async move {
        let files = f.await.unwrap_or_default();
        files.into_iter().map(|f| f.path().to_owned()).collect()
    })
}

/// Whether a dialog is to open next.
#[cfg(test)]
pub(crate) fn asked(ctx: &Context) -> bool {
    slot(ctx, |slot| matches!(slot, Slot::Requested(_)))
}

impl Desktop {
    pub(crate) fn present_picker(&mut self, ctx: &Context, frame: &eframe::Frame) {
        self.start_picker(ctx, |kind, dialog| open(frame, kind, dialog));
    }

    #[cfg(test)]
    pub(crate) fn mock_selected_files(&mut self, ctx: &Context, paths: Paths) {
        self.start_picker(ctx, move |kind, _| {
            assert!(matches!(kind, Kind::Files | Kind::Save));
            Ok(Box::pin(std::future::ready(paths)))
        });
        assert!(self.native_picker.is_some());
    }

    fn start_picker(
        &mut self,
        ctx: &Context,
        launch: impl FnOnce(Kind, rfd::AsyncFileDialog) -> Result<Selection, &'static str>,
    ) {
        let Some(request) = slot(ctx, |slot| {
            let Slot::Requested(req) = slot else {
                return None;
            };
            let owner = match req.target {
                Target::Field(id) => Some(id),
                _ => None,
            };
            let Slot::Requested(req) = std::mem::replace(slot, Slot::Waiting { owner, seen: true })
            else {
                unreachable!()
            };
            Some(req)
        }) else {
            return;
        };
        let focus = ctx.memory(|m| m.focused());
        let result = match launch(request.kind, request.dialog) {
            Ok(task) => task,
            Err(error) => {
                self.error = Some(error.into());
                Box::pin(std::future::ready(vec![]))
            }
        };
        self.native_picker = Some(Pending {
            target: request.target,
            result,
            focus,
        });
        ctx.request_repaint();
    }

    pub(crate) fn poll_picker(&mut self, ctx: &Context) {
        let mounted = slot(ctx, |slot| match slot {
            Slot::Waiting { seen, .. } => std::mem::take(seen),
            Slot::Ready(..) => {
                *slot = Slot::Idle;
                false
            }
            _ => false,
        });
        // The window may have got narrow under the picker.
        let sidebar_visible = self.project_sidebar_visible() || self.side_room.tucked(Side::Left);
        let Some(picker) = self.native_picker.as_mut() else {
            return;
        };
        let stale = match &picker.target {
            Target::Field(_) => !mounted,
            Target::Markdown(workspace, _) => {
                self.workspace.as_ref() != Some(workspace)
                    || self.next.is_some()
                    || self.page != Page::Workbench
            }
            // Import belongs to the project sidebar, also present on other
            // pages when the app rail is off. Its menu closes on selection.
            Target::Import => !sidebar_visible,
            // They hold what they write.
            #[cfg(target_os = "macos")]
            Target::Pdf(_) => false,
            Target::Picture(_) => false,
            Target::Discard => true,
        };
        if stale {
            picker.target = Target::Discard;
        }
        // Gestures delivered to the native sheet must not also activate a
        // shortcut, submit the underlying form or drop a folder in the sidebar.
        ctx.input_mut(|i| {
            i.events.clear();
            i.raw.dropped_files.clear();
            i.raw.hovered_files.clear();
        });
        let waker = Waker::from(Arc::new(Repaint(ctx.clone())));
        let Poll::Ready(mut paths) = picker
            .result
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&waker))
        else {
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        };
        let picker = self.native_picker.take().unwrap();
        slot(ctx, |s| *s = Slot::Idle);
        if let Some(id) = picker.focus
            && !matches!(picker.target, Target::Discard)
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        match picker.target {
            Target::Field(id) => slot(ctx, |s| *s = Slot::Ready(id, paths)),
            Target::Import if let Some(folder) = paths.pop() => self.import_nested(ctx, &folder),
            Target::Markdown(workspace, second) if let Some(file) = paths.pop() => {
                self.open_picked_markdown(&workspace, second, file)
            }
            #[cfg(target_os = "macos")]
            Target::Pdf(source) if let Some(to) = paths.pop() => self.export_pdf(ctx, *source, to),
            Target::Picture(bytes) if let Some(to) = paths.pop() => {
                crate::chat::picture_out::save(ctx, bytes, to)
            }
            _ => {}
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
