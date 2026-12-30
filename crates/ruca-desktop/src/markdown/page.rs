//! One Markdown document as it stands on a page: which sections of it are open, and where its
//! links and pictures lead.

use super::{html, pictures};
use crate::{chat, icons, icons::Icon, theme};
use eframe::egui::{self, Id, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, text::LayoutJob};
use egui_commonmark::{Block, CommonMarkCache, CommonMarkViewer};
use std::{collections::BTreeSet, sync::Arc};

const TAG: &str = "ruca-markdown-page";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Site {
    Chat,
    /// A document of the workspace, whose links can lead to its other files.
    Workspace,
    /// A text that belongs to no folder here, such as a comment on GitHub.
    Elsewhere,
}

#[derive(Clone, Copy)]
pub(crate) struct Page {
    /// Tells the document from the others whose sections open and close.
    pub id: Id,
    pub site: Site,
    /// The sections of the document that come before this part of it.
    pub first: usize,
    /// Every section is open, as Find looks through them.
    pub unfold: bool,
}

/// The sections that were opened or closed by hand, by their number in the document.
type Turned = Arc<BTreeSet<usize>>;

fn turned(ctx: &egui::Context, id: Id) -> Turned {
    let id = id.with("markdown-sections");
    ctx.data(|d| d.get_temp(id)).unwrap_or_default()
}

/// Which sections of the document `id` are open, by number and by what the document asks for.
pub(crate) fn open_sections(ctx: &egui::Context, id: Id) -> impl Fn(usize, bool) -> bool + use<> {
    let turned = turned(ctx, id);
    move |section, open| open != turned.contains(&section)
}

/// Changes when a section of the document is opened or closed.
pub(crate) fn sections_stamp(ctx: &egui::Context, id: Id) -> Id {
    Id::new(turned(ctx, id))
}

impl Page {
    pub(crate) fn current(ui: &Ui) -> Option<Self> {
        ui.stack()
            .iter()
            .find_map(|node| node.tags().get_downcast::<Self>(TAG).copied())
    }

    /// Whether Find or the notes only measure the document here. They draw it disabled, and
    /// words that are not its own must not be seen by them. A comment has neither of them, but
    /// it can stand in a form that is disabled while it is sent.
    pub(super) fn measured(&self, ui: &Ui) -> bool {
        self.site != Site::Elsewhere && !ui.is_enabled()
    }

    pub(crate) fn show(self, ui: &mut Ui, cache: &mut CommonMarkCache, text: &str) -> Response {
        let events = if self.site == Site::Workspace {
            super::events(text)
        } else {
            super::plain_events(text)
        };
        self.show_events(ui, cache, events, 0)
    }

    /// Draws a part of a document. `tables` is how many stand before it: a table keeps the
    /// widths of its columns under its number.
    pub(super) fn show_events(
        self,
        ui: &mut Ui,
        cache: &mut CommonMarkCache,
        events: html::Events,
        tables: usize,
    ) -> Response {
        self.draw(ui, cache, tables, |viewer, ui, cache| {
            viewer.show_events(ui, cache, events).response
        })
    }

    /// Draws a document that is known by its blocks: see [`CommonMarkViewer::show_blocks`].
    pub(crate) fn show_blocks(
        self,
        ui: &mut Ui,
        cache: &mut CommonMarkCache,
        blocks: &mut [Block],
        skips: &mut dyn FnMut(&Block, Rect) -> bool,
    ) -> Response {
        self.draw(ui, cache, 0, |viewer, ui, cache| {
            viewer.show_blocks(ui, cache, blocks, skips).response
        })
    }

    fn draw(
        self,
        ui: &mut Ui,
        cache: &mut CommonMarkCache,
        tables: usize,
        show: impl FnOnce(CommonMarkViewer, &mut Ui, &mut CommonMarkCache) -> Response,
    ) -> Response {
        cache.render_image = Some(pictures::show);
        cache.render_diagram = Some(super::diagrams::show);
        cache.render_details = Some(section);
        let info = egui::UiStackInfo::default().with_tag_value(TAG, self);
        let scope = egui::UiBuilder::new()
            .id_salt(("markdown-tables", tables))
            .ui_stack_info(info);
        let viewer = CommonMarkViewer::new().explicit_image_uri_scheme(true);
        ui.scope_builder(scope, |ui| show(viewer, ui, cache)).inner
    }
}

/// Says where a link leads while it is pointed at, as its text can name another address. Its host
/// is written as the network knows it.
pub(crate) fn tell_address(link: Response, href: &str) -> Response {
    link.on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width);
        ui.label(url::Url::parse(href).map_or_else(|_| href.to_owned(), String::from));
    })
}

/// Draws a text that belongs to no folder here, such as a comment on GitHub.
pub(crate) fn text(ui: &mut Ui, cache: &mut CommonMarkCache, text: &str) {
    searched(ui, cache, text, false);
}

/// The same, with all of its sections open if one is searched for in it.
pub(crate) fn searched(
    ui: &mut Ui,
    cache: &mut CommonMarkCache,
    text: &str,
    unfold: bool,
) -> Response {
    let page = Page {
        id: ui.id().with(text),
        site: Site::Elsewhere,
        first: 0,
        unfold,
    };
    cache.render_link = Some(|ui: &mut Ui, href: &str, label: LayoutJob| {
        if chat::web_link(href) {
            let link = tell_address(ui.hyperlink_to(label, href), href);
            // Selectable text replaces the role in egui.
            ui.ctx().accesskit_node_builder(link.id, |node| {
                node.set_role(egui::accesskit::Role::Link);
            });
        } else {
            // The system would open whatever claims its scheme, or a file of that name.
            ui.label(label).on_hover_text(href);
        }
    });
    let shown = page.show(ui, cache, text);
    cache.render_link = None;
    shown
}

/// The line that opens and closes a section of a document.
fn section(
    ui: &mut Ui,
    section: usize,
    open: bool,
    name: &str,
    summary: &mut dyn FnMut(&mut Ui),
) -> bool {
    let Some(page) = Page::current(ui) else {
        summary(ui);
        return true;
    };
    let section = page.first + section;
    let mut open = page.unfold || open_sections(ui.ctx(), page.id)(section, open);
    let scope = egui::UiBuilder::new()
        .id_salt(("markdown-section", section))
        .sense(Sense::click());
    let line = ui.scope_builder(scope, |ui| {
        let back = ui.painter().add(egui::Shape::Noop);
        // Its text is pressed, not selected. A link in it stays a link.
        ui.style_mut().interaction.selectable_labels = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let height = ui.text_style_height(&egui::TextStyle::Body);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, height), Sense::hover());
            let icon = egui::Rect::from_center_size(
                rect.center() - egui::vec2(2.0, 0.0),
                egui::Vec2::splat(14.0),
            );
            let chevron = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let ink = theme::palette(ui.ctx()).muted_foreground;
            icons::paint(ui.painter(), icon, chevron, ink);
            if name.is_empty() {
                ui.add_visible(!page.measured(ui), egui::Label::new("Details"));
            }
            summary(ui);
        });
        back
    });
    let (back, line) = (line.inner, line.response);
    let line = line.on_hover_cursor(egui::CursorIcon::PointingHand);
    if line.hovered() || line.has_focus() {
        let fill = theme::palette(ui.ctx()).accent;
        let shape = egui::Shape::rect_filled(line.rect, 4, fill);
        ui.painter().set(back, shape);
    }
    let name = if name.is_empty() { "Details" } else { name };
    line.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    if line.clicked() && !page.unfold {
        let mut changed = turned(ui.ctx(), page.id);
        let sections = Arc::make_mut(&mut changed);
        if !sections.remove(&section) {
            sections.insert(section);
        }
        let id = page.id.with("markdown-sections");
        ui.data_mut(|d| d.insert_temp(id, changed));
        ui.ctx().request_repaint();
        open = !open;
    }
    ui.ctx()
        .accesskit_node_builder(line.id, |node| node.set_expanded(open));
    open
}

#[cfg(test)]
mod tests;
