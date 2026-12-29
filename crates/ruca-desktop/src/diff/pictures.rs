//! Orca's Original beside Modified in the place of Git's "Binary files differ". The patch's
//! own object IDs name what is read, so a picture never shows another version than its line.
use super::{DiffView, Line};
use crate::{
    controls,
    icons::{self, Icon},
    job::Job,
    theme,
    workbench::picture::{View, zoom_bar, zoom_step},
};
use eframe::egui::{
    self, Align2, Color32, Context, FontId, Rect, Sense, TextFormat, Ui, Vec2, WidgetInfo,
    WidgetType,
    load::{SizeHint, SizedTexture, TexturePoll},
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
    /// Shown over the window, zoomed and moved like this.
    large: Option<View>,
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
    /// Held weakly by each running read, and shared by the views of a page.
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
            large: None,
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
        (worktree, submodule): (&Path, Option<&str>),
        path: &str,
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
            if Arc::weak_count(reads) >= READS {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return;
            }
            self.stale = false;
            let (side, turn) = (side.clone(), Arc::downgrade(reads));
            let (root, module) = (worktree.to_owned(), submodule.map(str::to_owned));
            let path = path.to_owned();
            self.reading = Some(Job::on(ctx, worktree, move || {
                let _turn = turn;
                picture::read(&root, module.as_deref(), &side, &path).map(Arc::from)
            }));
        }
    }

    /// The decoded picture, or what to say in its place.
    fn texture(&self, ctx: &Context) -> Result<SizedTexture, String> {
        let options = egui::TextureOptions::LINEAR;
        match &self.loaded {
            _ if self.side.is_none() => Err("No preview".to_owned()),
            None => Err("Loading preview…".to_owned()),
            Some(Err(error)) => Err(format!("Failed to load file preview\n{error}")),
            Some(Ok(shown)) => {
                match ctx.try_load_texture(&shown.uri, options, SizeHint::default()) {
                    Ok(TexturePoll::Ready { texture }) => Ok(texture),
                    Ok(TexturePoll::Pending { .. }) => Err("Loading preview…".to_owned()),
                    Err(error) => Err(format!("Failed to load file preview\n{error}")),
                }
            }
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
        let texture = self.texture(ui.ctx());
        let message = match (&texture, &self.loaded) {
            (Ok(ready), Some(Ok(shown))) => {
                if self.size.replace(ready.size) != Some(ready.size) {
                    ui.ctx().request_repaint();
                }
                let size = format!("{} × {}", ready.size.x, ready.size.y);
                painter.text(
                    pos2(rect.left() + 12.0, rect.bottom() - FOOT / 2.0),
                    Align2::LEFT_CENTER,
                    format!("{size}   {:.1} KiB", shown.bytes.len() as f32 / 1024.0),
                    theme::sans(12.0),
                    p.muted_foreground,
                );
                size
            }
            (Err(message), _) => message.clone(),
            _ => String::new(),
        };
        if let (Ok(texture), Some(size)) = (&texture, self.scaled(rect.width(), most)) {
            painter.image(
                texture.id,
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
        let Ok(texture) = texture else { return };
        // Orca's button: seen with the pointer over the picture, or the keyboard on it.
        let spot = Rect::from_min_size(
            pos2(rect.right() - 32.0, body.top() + 8.0),
            Vec2::splat(24.0),
        );
        let id = ui.id().with(("expand-picture", path, self.label));
        let expand = ui.interact(spot, id, Sense::click());
        expand.widget_info(|| {
            let label = format!("Expand image: {path}, {}", self.label);
            WidgetInfo::labeled(WidgetType::Button, true, label)
        });
        if ui.rect_contains_pointer(rect) || expand.has_focus() {
            let hot = expand.hovered() || expand.has_focus();
            painter.rect_filled(spot, 6.0, p.background.gamma_multiply(0.8));
            let ink = if hot {
                p.foreground
            } else {
                p.muted_foreground
            };
            icons::paint(&painter, spot.shrink(5.0), Icon::named("Maximize2"), ink);
        }
        if expand.on_hover_text("Expand image").clicked() {
            self.large = Some(View::new(texture.size));
            ui.ctx().request_repaint();
        }
    }

    /// Draws the picture over the window. True once it is closed.
    fn enlarge(&mut self, ctx: &Context, path: &str) -> bool {
        let Some(mut view) = self.large else {
            return false;
        };
        let p = theme::palette(ctx);
        let texture = self.texture(ctx);
        let step = zoom_step(ctx);
        let room = ctx.screen_rect().size();
        let title = format!("{} {path}", self.label);
        let modal = egui::Modal::new(egui::Id::new("diff-picture-large"))
            .frame(controls::dialog_frame(ctx).inner_margin(14))
            .show(ctx, |ui| {
                ui.set_width((room.x - 54.0).max(220.0));
                let close = controls::strip(ui, 28.0, 0.0, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = "Close preview";
                        let tip = "Close preview (Esc)";
                        let close = controls::small_icon_button_tip(ui, Icon::Close, label, tip);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(&title).truncate())
                                .on_hover_text(&title);
                        });
                        close.clicked()
                    })
                    .inner
                });
                let size = vec2(ui.available_width(), (room.y - 150.0).max(80.0));
                let (area, canvas) = ui.allocate_exact_size(size, Sense::click_and_drag());
                let painter = ui.painter_at(area);
                painter.rect_filled(area, 6.0, p.muted_foreground.gamma_multiply(0.08));
                let message = match &texture {
                    Ok(texture) => format!("{} × {}", texture.size.x, texture.size.y),
                    Err(message) => message.clone(),
                };
                canvas.widget_info(|| {
                    let label = format!("Image preview: {title}, {message}");
                    WidgetInfo::labeled(WidgetType::Image, true, label)
                });
                if let Ok(texture) = &texture
                    && view.size != texture.size
                {
                    view = View::new(texture.size);
                }
                let fit = view.fit_scale(area, false);
                view.contain(area, fit);
                if texture.is_ok() {
                    if let Some(step) = step {
                        view.step(area, fit, step == 0.0, step as i32);
                    }
                    view.interact(&canvas, fit);
                }
                ui.horizontal(|ui| {
                    zoom_bar(ui, &mut view, area, fit, texture.is_ok());
                    if texture.is_ok() {
                        ui.weak(&message);
                    }
                });
                if let Ok(texture) = &texture {
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    painter.image(texture.id, view.rect(area, fit), uv, Color32::WHITE);
                } else {
                    let ink = p.muted_foreground;
                    let text = painter.layout(message, theme::sans(13.0), ink, area.width());
                    let at = Align2::CENTER_CENTER.align_size_within_rect(text.size(), area);
                    painter.galley(at.min, text, ink);
                }
                close
            });
        self.large = Some(view);
        modal.inner || modal.should_close()
    }
}

impl Pictures {
    /// Whether a picture is shown over the window.
    pub fn large(&self) -> bool {
        let mut panes = self.list.values().flat_map(|picture| &picture.panes);
        panes.any(|pane| pane.large.is_some())
    }

    /// Lets go of the pictures themselves. Their places keep their size.
    pub fn rest(&mut self) {
        for pane in self.list.values_mut().flat_map(|p| &mut p.panes) {
            (pane.reading, pane.loaded, pane.drawn) = (None, None, false);
        }
    }

    /// Reads no more pictures at once than all that share `reads`.
    pub fn share(&mut self, reads: &Arc<()>) {
        if !Arc::ptr_eq(&self.reads, reads) {
            self.reads = reads.clone();
        }
    }

    pub fn height(&self, line: Option<&usize>) -> Option<f32> {
        Some(self.list.get(line?)?.height)
    }

    pub fn lines(&self) -> impl Iterator<Item = &usize> {
        self.list.keys()
    }

    /// The picture chosen to be seen large, also when its line has gone out of view.
    pub fn enlarge(&mut self, ctx: &Context) {
        let chosen = self.list.values_mut().find_map(|picture| {
            let pane = picture.panes.iter_mut().find(|pane| pane.large.is_some())?;
            Some((picture.path.as_str(), pane))
        });
        let Some((path, pane)) = chosen else { return };
        pane.drawn = true;
        let place = (self.worktree.as_path(), self.submodule.as_deref());
        pane.poll(ctx, &self.reads, place, path);
        if pane.enlarge(ctx, path) {
            pane.large = None;
        }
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
            let place = (self.worktree.as_path(), self.submodule.as_deref());
            pane.poll(ui.ctx(), &self.reads, place, &picture.path);
            pane.show(ui, rect, most, &picture.path);
        }
    }
}

fn column(width: f32, columns: usize) -> f32 {
    ((width - GAP * (columns - 1) as f32) / columns as f32).max(1.0)
}

impl DiffView {
    /// Shows two versions in the place of the patch's last line.
    pub(super) fn show_picture(
        &mut self,
        worktree: &Path,
        path: &str,
        [old, new]: [Option<Side>; 2],
    ) {
        let picture = Picture {
            path: path.to_owned(),
            ids: String::new(),
            panes: vec![Pane::new("Original", old), Pane::new("Modified", new)],
            height: 0.0,
            most: f32::INFINITY,
        };
        self.pictures = Pictures {
            worktree: worktree.to_owned(),
            list: [(self.lines.len().saturating_sub(1), picture)].into(),
            ..Default::default()
        };
    }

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
        // What `ids` stands on, until the first text of the file.
        let mut head = None;
        let sides = |ids: &str| {
            let pair = ids
                .split(' ')
                .nth(1)
                .and_then(|ids| ids.split_once(".."))
                .filter(|(old, new)| valid_id(old) && valid_id(new));
            let exists = |id: &str| id.bytes().any(|b| b != b'0');
            pair.map(|(old, new)| {
                (
                    exists(old).then(|| Side::Blob(old.to_owned())),
                    exists(new).then(|| match after {
                        // Git names the working file's bytes without storing them.
                        Side::Working => Side::Working,
                        _ => Side::Blob(new.to_owned()),
                    }),
                )
            })
        };
        for (at, (line, kind)) in self.text.lines().zip(&self.lines).enumerate() {
            if let Some(file) = files.next_if(|file| file.0 == at) {
                path = &file.1;
            }
            if !crate::workbench::is_picture(Path::new(path)) {
                continue;
            }
            let mut at = at;
            let panes = if !matches!(kind, Line::Meta | Line::Hunk) {
                // The text that Git LFS has in Git stays below its pictures.
                let lfs = line.get(1..) == Some(picture::LFS_POINTER);
                let Some((old, new)) = head.take().filter(|_| lfs).and_then(|line| {
                    at = line;
                    sides(ids)
                }) else {
                    continue;
                };
                vec![Pane::new("Original", old), Pane::new("Modified", new)]
            } else if *kind == Line::Hunk {
                continue;
            } else if line.starts_with("diff --") {
                (ids, same, head) = ("", false, None);
                continue;
            } else if line.starts_with("index ") {
                (ids, head) = (line, Some(at));
                continue;
            } else if line == "similarity index 100%" {
                same = true;
                continue;
            } else if same && line.starts_with("rename to ") {
                vec![Pane::new("Renamed, unchanged", Some(after.clone()))]
            } else if same && line.starts_with("copy to ") {
                vec![Pane::new("Copied, unchanged", Some(after.clone()))]
            } else if line.starts_with("Binary files ") {
                let (old, new) = match sides(ids) {
                    Some(sides) => sides,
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
        // A file's own tab opens at its first change, which Git LFS has below the pictures.
        if self.file_tab
            && let Some((reveal, first)) = self.reveal.as_mut().zip(list.keys().next())
        {
            *reveal = (*first).min(*reveal);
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
                    if pane.label == before.label && pane.side.is_some() {
                        pane.large = before.large;
                    }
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
