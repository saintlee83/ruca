//! Orca's Original beside Modified in the place of Git's "Binary files differ". The patch's
//! own object IDs name what is read, so a picture never shows another version than its line.
use super::{DiffView, Line};
use crate::{job::Job, theme};
use eframe::egui::{
    self, Align2, Color32, Context, FontId, Rect, Sense, TextFormat, Ui, Vec2, WidgetInfo,
    WidgetType,
    load::{SizeHint, TexturePoll},
    pos2,
    text::LayoutJob,
    vec2,
};
use ruca_workspace::comparison::{
    file::{Source, SubmoduleView},
    history::valid_id,
    picture::{self, Side},
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const GAP: f32 = 12.0;
const LABEL: f32 = 28.0;
const FOOT: f32 = 24.0;
/// The body of a side without a picture, and the space around one.
const EMPTY: f32 = 128.0;
const PADDING: f32 = 16.0;
/// Orca gives the pictures of a file's own tab this height, and those of a review their own.
const TAB_HEIGHT: f32 = 512.0;
/// Scrolling past many pictures reads this many at a time.
const READS: usize = 4;

/// The encoded picture in egui's cache, whose loader decodes it within the shared limits and
/// frees the texture once it is not drawn.
struct Loaded {
    ctx: Context,
    uri: String,
    bytes: Arc<[u8]>,
}

impl Drop for Loaded {
    fn drop(&mut self) {
        self.ctx.forget_image(&self.uri);
    }
}

struct Pane {
    label: &'static str,
    side: Option<Side>,
    reading: Option<Job<Arc<[u8]>>>,
    loaded: Option<io::Result<Loaded>>,
    stale: bool,
    /// Kept while the picture is out of view, so what is below it stays in its place.
    size: Option<Vec2>,
    drawn: bool,
}

struct Picture {
    path: String,
    /// The patch's own line about the two versions.
    ids: String,
    panes: Vec<Pane>,
    height: f32,
    /// The most height one side's picture takes.
    most: f32,
}

#[derive(Default)]
pub(super) struct Pictures {
    worktree: PathBuf,
    submodule: Option<String>,
    reads: Arc<()>,
    /// By the line of the patch each stands on.
    list: BTreeMap<usize, Picture>,
}

/// Leaves room for a picture on its line.
pub(super) fn space(job: &mut LayoutJob, font: &FontId, line: &str, height: f32) {
    let tall = TextFormat {
        font_id: font.clone(),
        line_height: Some(height),
        ..Default::default()
    };
    job.append(" ", 0.0, tall);
    if line.ends_with('\n') {
        job.append("\n", 0.0, TextFormat::simple(font.clone(), Color32::WHITE));
    }
}

impl Pane {
    fn new(label: &'static str, side: Option<Side>) -> Self {
        Self {
            label,
            side,
            reading: None,
            loaded: None,
            stale: false,
            size: None,
            drawn: false,
        }
    }

    fn scaled(&self, width: f32, most: f32) -> Option<Vec2> {
        let size = self.size?;
        let scale = ((width - 2.0 * PADDING) / size.x).min(most / size.y);
        Some(size * scale.clamp(0.0, 1.0))
    }

    fn height(&self, width: f32, most: f32) -> f32 {
        let body = self.scaled(width, most);
        let foot = if self.side.is_some() { FOOT } else { 0.0 };
        LABEL + body.map_or(EMPTY, |size| (size.y + 2.0 * PADDING).max(EMPTY)) + foot
    }

    /// Only a commit's or an object's bytes cannot have changed since they were read.
    fn reread(&mut self) {
        let moves = matches!(self.side, Some(Side::Index | Side::Working));
        if moves {
            self.reading = None;
        }
        self.stale = moves || matches!(self.loaded, Some(Err(_)));
    }

    fn poll(
        &mut self,
        ctx: &Context,
        reads: &Arc<()>,
        path: &str,
        read: impl FnOnce(&Side) -> io::Result<Vec<u8>> + Send + 'static,
    ) {
        let Some(side) = &self.side else { return };
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            let same = matches!((&self.loaded, &result),
                (Some(Ok(shown)), Ok(bytes)) if shown.bytes == *bytes);
            if !same {
                self.loaded = Some(result.map(|bytes| {
                    let ext = path.rsplit('.').next().unwrap_or_default();
                    let uri = format!(
                        "bytes://workspace/diff/{}.{ext}",
                        ruca_sessions::Uuid::new_v4()
                    );
                    ctx.include_bytes(uri.clone(), bytes.clone());
                    Loaded {
                        ctx: ctx.clone(),
                        uri,
                        bytes,
                    }
                }));
            }
        }
        if self.reading.is_none() && (self.stale || self.loaded.is_none()) {
            if Arc::strong_count(reads) > READS {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return;
            }
            self.stale = false;
            let (side, turn) = (side.clone(), reads.clone());
            self.reading = Some(Job::start(ctx, move || {
                let _turn = turn;
                read(&side).map(Arc::from)
            }));
        }
    }

    fn show(&mut self, ui: &Ui, rect: Rect, most: f32, path: &str) {
        let p = theme::palette(ui.ctx());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 6.0, p.muted_foreground.gamma_multiply(0.08));
        painter.text(
            rect.min + vec2(12.0, LABEL / 2.0),
            Align2::LEFT_CENTER,
            self.label,
            theme::sans(12.0),
            p.muted_foreground,
        );
        let foot = if self.side.is_some() { FOOT } else { 0.0 };
        let body = Rect::from_min_max(rect.min + vec2(0.0, LABEL), rect.max - vec2(0.0, foot));
        let mut texture = None;
        let message = match &self.loaded {
            _ if self.side.is_none() => "No preview".to_owned(),
            None => "Loading preview…".to_owned(),
            Some(Err(error)) => format!("Failed to load file preview\n{error}"),
            Some(Ok(shown)) => {
                let options = egui::TextureOptions::LINEAR;
                match ui
                    .ctx()
                    .try_load_texture(&shown.uri, options, SizeHint::default())
                {
                    Ok(TexturePoll::Ready { texture: ready }) => {
                        if self.size.replace(ready.size) != Some(ready.size) {
                            ui.ctx().request_repaint();
                        }
                        painter.text(
                            pos2(rect.left() + 12.0, rect.bottom() - FOOT / 2.0),
                            Align2::LEFT_CENTER,
                            format!(
                                "{} × {}   {:.1} KiB",
                                ready.size.x,
                                ready.size.y,
                                shown.bytes.len() as f32 / 1024.0
                            ),
                            theme::sans(12.0),
                            p.muted_foreground,
                        );
                        texture = Some(ready.id);
                        format!("{} × {}", ready.size.x, ready.size.y)
                    }
                    Ok(TexturePoll::Pending { .. }) => "Loading preview…".to_owned(),
                    Err(error) => format!("Failed to load file preview\n{error}"),
                }
            }
        };
        if let (Some(texture), Some(size)) = (texture, self.scaled(rect.width(), most)) {
            painter.image(
                texture,
                Rect::from_center_size(body.center(), size),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let font = theme::sans(13.0);
            let width = (body.width() - 24.0).max(1.0);
            let text = painter.layout(message.clone(), font, p.muted_foreground, width);
            let at = Align2::CENTER_CENTER.align_size_within_rect(text.size(), body);
            painter.galley(at.min, text, p.muted_foreground);
        }
        let hit = ui.interact(
            rect.intersect(ui.clip_rect()),
            ui.id().with(("diff-picture", path, self.label)),
            Sense::hover(),
        );
        hit.widget_info(|| {
            let label = format!("{} {path}: {message}", self.label);
            WidgetInfo::labeled(WidgetType::Image, true, label)
        });
    }
}

impl Pictures {
    pub fn height(&self, line: Option<&usize>) -> Option<f32> {
        Some(self.list.get(line?)?.height)
    }

    pub fn lines(&self) -> impl Iterator<Item = &usize> {
        self.list.keys()
    }

    /// Draws the picture on `line` over the room its row left, as far as it is in view.
    pub fn show(&mut self, ui: &Ui, line: usize, band: Rect, split: bool) {
        let Some(picture) = self.list.get_mut(&line) else {
            return;
        };
        let clip = ui.clip_rect();
        if !band.intersects(clip) {
            return;
        }
        ui.painter()
            .rect_filled(band, 0, theme::palette(ui.ctx()).background);
        let inner = band.shrink(GAP);
        let columns = if split { picture.panes.len() } else { 1 };
        let width = column(inner.width(), columns);
        let most = picture.most;
        let mut min = inner.min;
        for pane in &mut picture.panes {
            let height = if split {
                inner.height()
            } else {
                pane.height(width, most)
            };
            let rect = Rect::from_min_size(min, vec2(width, height));
            if split {
                min.x += width + GAP;
            } else {
                min.y += height + GAP;
            }
            if !rect.intersects(clip) {
                continue;
            }
            pane.drawn = true;
            let (root, module) = (self.worktree.clone(), self.submodule.clone());
            let path = picture.path.clone();
            pane.poll(ui.ctx(), &self.reads, &picture.path, move |side| {
                picture::read(&root, module.as_deref(), side, &path)
            });
            pane.show(ui, rect, most, &picture.path);
        }
    }
}

fn column(width: f32, columns: usize) -> f32 {
    ((width - GAP * (columns - 1) as f32) / columns as f32).max(1.0)
}

impl DiffView {
    /// Shows the changed pictures of this patch, which compares what `source` says.
    pub(crate) fn compare_pictures(&mut self, worktree: &Path, source: &Source) {
        let mut submodule = None;
        let after = match source {
            Source::Staged => Side::Index,
            Source::Unstaged | Source::Untracked => Side::Working,
            Source::Committed(revision) => Side::Commit(revision.head.clone()),
            Source::Commit(id) => Side::Commit(id.clone()),
            Source::Submodule { root, view, .. } => {
                submodule = Some(root.clone());
                match view {
                    SubmoduleView::Index => Side::Index,
                    SubmoduleView::Working | SubmoduleView::Untracked => Side::Working,
                    SubmoduleView::Commits { to, .. } => Side::Commit(to.clone()),
                }
            }
        };
        let untracked = matches!(
            source,
            Source::Untracked
                | Source::Submodule {
                    view: SubmoduleView::Untracked,
                    ..
                }
        );
        let mut list = BTreeMap::new();
        let mut files = self.files.iter().peekable();
        let (mut path, mut ids, mut same) = ("", "", false);
        for (at, (line, kind)) in self.text.lines().zip(&self.lines).enumerate() {
            if let Some(file) = files.next_if(|file| file.0 == at) {
                path = &file.1;
            }
            if *kind != Line::Meta || !crate::workbench::is_picture(Path::new(path)) {
                continue;
            }
            let panes = if line.starts_with("diff --") {
                (ids, same) = ("", false);
                continue;
            } else if line.starts_with("index ") {
                ids = line;
                continue;
            } else if line == "similarity index 100%" {
                same = true;
                continue;
            } else if same && line.starts_with("rename to ") {
                vec![Pane::new("Renamed, unchanged", Some(after.clone()))]
            } else if same && line.starts_with("copy to ") {
                vec![Pane::new("Copied, unchanged", Some(after.clone()))]
            } else if line.starts_with("Binary files ") {
                let pair = ids
                    .split(' ')
                    .nth(1)
                    .and_then(|ids| ids.split_once(".."))
                    .filter(|(old, new)| valid_id(old) && valid_id(new));
                let exists = |id: &str| id.bytes().any(|b| b != b'0');
                let (old, new) = match pair {
                    Some((old, new)) => (
                        exists(old).then(|| Side::Blob(old.to_owned())),
                        exists(new).then(|| match after {
                            // Git names the working file's bytes without storing them.
                            Side::Working => Side::Working,
                            _ => Side::Blob(new.to_owned()),
                        }),
                    ),
                    // Ruca's own patch of an untracked file.
                    None if untracked => (None, Some(Side::Working)),
                    None => continue,
                };
                vec![Pane::new("Original", old), Pane::new("Modified", new)]
            } else {
                continue;
            };
            list.insert(
                at,
                Picture {
                    path: path.to_owned(),
                    ids: ids.to_owned(),
                    panes,
                    height: 0.0,
                    most: if self.file_tab {
                        TAB_HEIGHT
                    } else {
                        f32::INFINITY
                    },
                },
            );
        }
        self.pictures = Pictures {
            worktree: worktree.to_owned(),
            submodule,
            reads: Default::default(),
            list,
        };
    }

    /// Goes on showing the pictures that are the same in the patch before this one.
    pub(crate) fn keep_pictures(&mut self, old: &mut Self) {
        for picture in self.pictures.list.values_mut() {
            let mut before = old.pictures.list.values_mut();
            let Some(before) = before.find(|before| before.path == picture.path) else {
                continue;
            };
            let sides = |picture: &Picture| -> Vec<_> {
                picture.panes.iter().map(|pane| pane.side.clone()).collect()
            };
            if before.ids == picture.ids && sides(before) == sides(picture) {
                std::mem::swap(picture, before);
            } else {
                for (pane, before) in picture.panes.iter_mut().zip(&before.panes) {
                    pane.size = before.size;
                }
            }
        }
        self.reread_pictures();
    }

    /// The files may have changed while the patch's text did not.
    pub(crate) fn reread_pictures(&mut self) {
        let pictures = self.pictures.list.values_mut();
        pictures
            .flat_map(|picture| &mut picture.panes)
            .for_each(Pane::reread);
    }

    /// Settles the room each picture needs, and lets go of those not in the last frame.
    pub(super) fn fit_pictures(&mut self, width: f32) {
        let mut moved = false;
        for picture in self.pictures.list.values_mut() {
            for pane in &mut picture.panes {
                if !std::mem::take(&mut pane.drawn) {
                    (pane.reading, pane.loaded) = (None, None);
                }
            }
            let columns = if self.split { picture.panes.len() } else { 1 };
            let width = column(width - 2.0 * GAP, columns);
            let heights = picture.panes.iter().map(|p| p.height(width, picture.most));
            let height = if self.split {
                heights.fold(0.0, f32::max)
            } else {
                heights.sum::<f32>() + GAP * (picture.panes.len() - 1) as f32
            } + 2.0 * GAP;
            moved |= std::mem::replace(&mut picture.height, height) != height;
        }
        if moved {
            self.galley = None;
            if let Some((_, left, right)) = &mut self.sides {
                (*left, *right) = (None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests;
