//! View one complete CommonMark document. The widget that the user
//! clicked owns the URL or code text, even when labels repeat in a reply.
mod html;
pub(crate) mod links;
use crate::{
    controls,
    icons::Icon,
    markdown::{
        growing::Growing,
        page::{Page, Site, tell_address},
    },
    theme, toast,
    workbench::text_layout::colors::Colors,
};
use eframe::egui::{self, Align, Id, Layout, RichText, Ui, text::LayoutJob};
use pulldown_cmark::{Event, Tag};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const TAG: &str = "ruca-chat-message";

#[derive(Clone)]
pub(crate) enum FileAction {
    Open(String),
    Preview(String),
    Copy(String),
}

#[derive(Clone)]
enum Target {
    Code(Arc<str>),
    Web(String),
    File(String),
}

struct State {
    id: Id,
    cwd: PathBuf,
    /// Whether a hovered link may be read for its card.
    previews: bool,
    /// Whether Find looks through it, sections that are folded included.
    unfold: AtomicBool,
    leading: f32,
    palette: theme::Palette,
    block: AtomicUsize,
    menu: OnceLock<Target>,
    file: OnceLock<FileAction>,
    scrollers: Mutex<Vec<CodeScroll>>,
}

/// Find measures the full message at horizontal offset zero. Translate
/// only hits on the lines whose code viewport has moved since then.
pub(super) struct CodeScroll {
    id: Id,
    viewport: egui::Rect,
    offset: f32,
    limit: f32,
}

impl CodeScroll {
    pub(super) fn contains(&self, rect: egui::Rect) -> bool {
        self.viewport.y_range().contains(rect.center().y)
    }

    pub(super) fn visible(&self, rect: egui::Rect) -> egui::Rect {
        rect.translate(egui::vec2(-self.offset, 0.))
            .intersect(self.viewport)
    }

    pub(super) fn reveal(&self, ctx: &egui::Context, rect: egui::Rect) {
        let visible = self.visible(rect);
        if visible.width() < rect.width()
            && let Some(mut state) = egui::scroll_area::State::load(ctx, self.id)
        {
            state.offset.x = (rect.center().x - self.viewport.center().x).clamp(0., self.limit);
            state.store(ctx, self.id);
            ctx.request_repaint();
        }
    }
}

#[derive(Clone)]
pub(super) struct Message(Arc<State>);

impl Message {
    pub fn new(
        turn: impl std::hash::Hash,
        leading: f32,
        palette: theme::Palette,
        cwd: &Path,
        previews: bool,
    ) -> Self {
        Self(Arc::new(State {
            id: Id::new(("chat-markdown", turn)),
            cwd: cwd.to_owned(),
            previews,
            unfold: AtomicBool::new(false),
            leading,
            palette,
            block: AtomicUsize::new(0),
            menu: OnceLock::new(),
            file: OnceLock::new(),
            scrollers: Mutex::default(),
        }))
    }

    fn current(ui: &Ui) -> Option<Self> {
        ui.stack()
            .iter()
            .find_map(|node| node.tags().get_downcast::<Self>(TAG).cloned())
    }

    pub fn show(
        &self,
        ui: &mut Ui,
        cache: &mut egui_commonmark::CommonMarkCache,
        text: &str,
    ) -> egui::Response {
        self.draw(ui, cache, |page, ui, cache| page.show(ui, cache, text))
    }

    /// Draws one that is still written. With `all`, what is out of sight is laid out too.
    pub fn grow(
        &self,
        ui: &mut Ui,
        cache: &mut egui_commonmark::CommonMarkCache,
        text: &mut Growing,
        all: bool,
    ) -> egui::Response {
        // Find measures all of it, disabled, and goes to places out of sight.
        let all = all || !ui.is_enabled() || self.0.unfold.load(Ordering::Relaxed);
        let clip = ui.clip_rect();
        self.draw(ui, cache, |page, ui, cache| {
            page.show_blocks(ui, cache, &mut text.blocks, &mut |block, rect| {
                let skips = !all && !clip.intersects(rect);
                if skips {
                    let code = |event: &&Event| matches!(event, Event::Start(Tag::CodeBlock(_)));
                    let codes = block.events().filter(code).count();
                    self.0.block.fetch_add(codes, Ordering::Relaxed);
                }
                skips
            })
        })
    }

    fn draw<R>(
        &self,
        ui: &mut Ui,
        cache: &mut egui_commonmark::CommonMarkCache,
        show: impl FnOnce(Page, &mut Ui, &mut egui_commonmark::CommonMarkCache) -> R,
    ) -> egui::Response {
        // Find may lay the reply out again on an invisible layer.
        self.0.block.store(0, Ordering::Relaxed);
        let info = egui::UiStackInfo::default()
            .with_tag_value(TAG, self.clone())
            .with_tag_value("commonmark.prose-line-height", self.0.leading);
        let scope = egui::UiBuilder::new()
            .id_salt(self.0.id)
            .ui_stack_info(info);
        cache.render_link = Some(render_link);
        cache.render_code_block = Some(render_code);
        let page = Page {
            id: self.0.id,
            site: Site::Chat,
            first: 0,
            unfold: self.0.unfold.load(Ordering::Relaxed),
        };
        let shown = ui.scope_builder(scope, |ui| show(page, ui, cache));
        // The cache also draws other pages, whose links and code would lose their buttons.
        cache.render_link = None;
        cache.render_code_block = None;
        shown.response
    }

    pub fn unfold(&self) {
        self.0.unfold.store(true, Ordering::Relaxed);
    }

    pub fn scrollers(&self) -> Vec<CodeScroll> {
        std::mem::take(&mut *self.0.scrollers.lock().unwrap())
    }

    pub fn file(&self) -> Option<FileAction> {
        self.0.file.get().cloned()
    }

    pub fn set_menu(&self, ui: &Ui, id: Id) {
        ui.data_mut(|data| {
            data.remove::<Target>(id);
            if let Some(target) = self.0.menu.get() {
                data.insert_temp(id, target.clone());
            }
        });
    }

    pub fn menu(&self, ui: &mut Ui, id: Id, files: Option<crate::terminal::LinkWorkspace<'_>>) {
        let Some(target) = ui.data(|data| data.get_temp::<Target>(id)) else {
            return;
        };
        if let Target::File(raw) = &target
            && let Some(files) = files.filter(|w| ruca_workspace::reach::answered(w.path).is_ok())
            && let Some(file) = links::resolve_from(raw, files, &self.0.cwd)
            && preview_item(ui, &file.path)
        {
            let _ = self.0.file.set(FileAction::Preview(raw.clone()));
            ui.close();
        }
        let label = match target {
            Target::Code(_) => "Copy code",
            Target::Web(_) => "Copy link",
            Target::File(_) => "Copy Path",
        };
        if controls::menu_item(ui, Icon::Copy, label).clicked() {
            match target {
                Target::Code(code) => copy_code(ui.ctx(), &code),
                Target::Web(url) => toast::copy(ui.ctx(), url, "link"),
                Target::File(raw) => {
                    let _ = self.0.file.set(FileAction::Copy(raw));
                }
            }
            ui.close();
        }
    }

    pub fn clear_menu(&self, ui: &Ui, id: Id) {
        ui.data_mut(|data| data.remove::<Target>(id));
    }
}

/// The menu item that shows a workspace page or Markdown file as it reads. Reports a click.
pub(super) fn preview_item(ui: &mut Ui, path: &Path) -> bool {
    let (icon, label) = match crate::diff::preview_of(path) {
        Some(crate::diff::Preview::Page) if crate::browser::html(path) => {
            (Icon::Globe, "Open in Ruca Browser")
        }
        Some(crate::diff::Preview::Markdown) => (Icon::named("Eye"), "Open Markdown Preview"),
        _ => return false,
    };
    controls::menu_item(ui, icon, label).clicked()
}

/// Opens what a link of the reply leads to in the workspace, as a click on it does.
pub(crate) fn open_link(ui: &Ui, href: &str) {
    if let Some(message) = Message::current(ui) {
        let _ = message.0.file.set(FileAction::Open(href.into()));
    }
}

fn render_link(ui: &mut Ui, href: &str, label: egui::text::LayoutJob) {
    let Some(message) = Message::current(ui) else {
        ui.label(label);
        return;
    };
    let web = links::external(href);
    let response = if web {
        ui.hyperlink_to(label, href)
    } else {
        ui.link(label).on_hover_text(href)
    };
    // Selectable text can replace the widget role with Label in egui.
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Link)
    });
    let carded = web
        && ((message.0.previews && super::github_links::peek(ui, &response, &message.0.cwd, href))
            || super::web_previews::peek(ui, &response, href));
    let response = if web && !carded {
        tell_address(response, href)
    } else {
        response
    };
    if response.secondary_clicked() {
        let target = if web {
            Target::Web(href.into())
        } else {
            Target::File(href.into())
        };
        let _ = message.0.menu.set(target);
    } else if !web && (response.clicked() || response.middle_clicked()) {
        let _ = message.0.file.set(FileAction::Open(href.into()));
    }
}

fn copy_code(ctx: &egui::Context, code: &str) {
    // ConPTY expects platform line endings. Match Orca's bound for
    // converting very large blocks on the clipboard gesture.
    let text = if cfg!(windows) && code.encode_utf16().count() <= 256 * 1024 {
        code.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        code.to_owned()
    };
    toast::copy(ctx, text, "code");
}

/// The code of a block in the colors of its language. A worker finds them: a long block that is
/// still written would hold the window each time it grows.
fn colored(ui: &Ui, block: Id, text: &str, language: &str) -> LayoutJob {
    type Drawn = egui::cache::FramePublisher<(egui::ViewportId, Id), Colors>;
    let key = (ui.ctx().viewport_id(), block);
    let mut colors = ui
        .memory_mut(|m| m.caches.cache::<Drawn>().get(&key).cloned())
        .unwrap_or_default();
    let code = LayoutJob {
        text: text.to_owned(),
        ..Default::default()
    };
    colors.update(
        ui,
        &Arc::new(code),
        Some(language).filter(|l| !l.is_empty()),
    );
    let plain = egui::TextFormat::simple(
        egui::TextStyle::Monospace.resolve(ui.style()),
        if ui.visuals().dark_mode {
            egui::Color32::LIGHT_GRAY
        } else {
            egui::Color32::DARK_GRAY
        },
    );
    let mut job = LayoutJob::default();
    let mut from = 0;
    for (until, format) in colors.at(0) {
        let part = from..until.min(text.len());
        if !part.is_empty() {
            from = part.end;
            let format = egui::TextFormat {
                font_id: plain.font_id.clone(),
                ..format.unwrap_or(&plain).clone()
            };
            job.append(&text[part], 0., format);
        }
    }
    if text.is_empty() {
        // It has the height of a line.
        job.append("", 0., plain);
    }
    ui.memory_mut(|m| m.caches.cache::<Drawn>().set(key, colors));
    job
}

fn render_code(ui: &mut Ui, lang: Option<&str>, code: &str, max_width: f32) {
    let Some(message) = Message::current(ui) else {
        ui.monospace(code);
        return;
    };
    let index = message.0.block.fetch_add(1, Ordering::Relaxed);
    let key = message.0.id.with(("code", index));
    if super::behavior::current(ui).inline_visuals
        && crate::markdown::diagrams::show(ui, lang, code, max_width)
    {
        return;
    }
    let language = lang
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or_default();
    let width = max_width.min(ui.available_width()).max(48.);
    let text = code.strip_suffix('\n').unwrap_or(code);
    let wrapped = ui.data(|d| d.get_temp::<bool>(key).unwrap_or_default());
    let p = message.0.palette;
    let page = html::is_page(language, text);
    // Find marks what the code says.
    let preview = page && html::previewing(ui, key) && !message.0.unfold.load(Ordering::Relaxed);
    let block = ui
        .allocate_ui_with_layout(egui::vec2(width, 0.), Layout::top_down(Align::Min), |ui| {
            egui::Frame::new()
                .fill(p.card)
                .stroke((1., p.border))
                .corner_radius(6)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing = egui::vec2(3., 5.);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !code.is_empty()
                                && controls::small_icon_button(ui, Icon::Copy, "Copy code")
                                    .clicked()
                            {
                                copy_code(ui.ctx(), code);
                            }
                            if !code.is_empty() && !preview {
                                let label = if wrapped {
                                    "Disable line wrap"
                                } else {
                                    "Wrap lines"
                                };
                                let fill = ui.painter().add(egui::Shape::Noop);
                                let toggle =
                                    controls::small_icon_button(ui, Icon::named("WrapText"), label);
                                toggle.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::Button,
                                        ui.is_enabled(),
                                        wrapped,
                                        label,
                                    )
                                });
                                if wrapped {
                                    ui.painter().set(
                                        fill,
                                        egui::Shape::rect_filled(toggle.rect, 4, p.wash(0.12)),
                                    );
                                }
                                if toggle.clicked() {
                                    ui.data_mut(|d| d.insert_temp(key, !wrapped));
                                    ui.ctx().request_repaint();
                                }
                            }
                            // The language label is decoration, never a Find target.
                            if page {
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    html::switch(ui, key, preview);
                                });
                            } else if !language.is_empty() && ui.is_enabled() {
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(language).size(11.).weak())
                                            .truncate(),
                                    );
                                });
                            }
                        });
                    });
                    if preview {
                        html::show(ui, key, text);
                        return;
                    }
                    let mut job = colored(ui, key, text, crate::markdown::language(language));
                    if wrapped {
                        job.wrap.break_anywhere = true;
                        ui.add(egui::Label::new(job).wrap().selectable(true));
                    } else {
                        let mut area = egui::ScrollArea::horizontal()
                            .id_salt(key.with("scroll"))
                            .auto_shrink([false, true]);
                        if !ui.is_enabled() {
                            area = area.horizontal_scroll_offset(0.);
                        }
                        let output = area.show(ui, |ui| {
                            ui.add(egui::Label::new(job).extend().selectable(true)).rect
                        });
                        let limit = output.content_size.x - output.inner_rect.width();
                        if limit > 0. && ui.is_enabled() {
                            message.0.scrollers.lock().unwrap().push(CodeScroll {
                                id: output.id,
                                // Horizontal ScrollArea reports its initial
                                // height, which can be zero in a wrapping row.
                                viewport: egui::Rect::from_x_y_ranges(
                                    output.inner_rect.x_range(),
                                    output.inner.y_range(),
                                ),
                                offset: output.state.offset.x,
                                limit,
                            });
                        }
                    }
                });
        })
        .response;
    if ui.is_enabled()
        && ui.input(|i| i.pointer.secondary_clicked())
        && ui.rect_contains_pointer(block.rect)
    {
        let _ = message.0.menu.set(Target::Code(code.into()));
    }
}

#[cfg(test)]
mod tests;
