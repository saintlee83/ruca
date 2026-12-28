//! The pictures of a Markdown document.
//!
//! A picture from the web is asked for once its button is pressed, and never before: the request
//! tells a stranger's server who reads this, and when. Until then a line says where it comes
//! from. A loaded one stays in memory while Ruca runs, for every document that shows the same
//! address, until newer ones need its room. It is never written to the disk.

use super::page::{Page, Site, tell_address};
use crate::{chat, controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{
    self, Frame, Id, Margin, Response, RichText, Sense, Ui, Vec2, WidgetInfo, WidgetType,
    load::{SizedTexture, TexturePoll},
};
use egui_commonmark::Image;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use url::Url;

/// How many load at once. A further one waits.
const MAX_LOADING: usize = 4;
const MAX_KEPT: usize = 64;
const MAX_BYTES: usize = 64 * 1024 * 1024;

const LOAD: &str = "Load image";
const RETRY: &str = "Try again";
const BROWSER: &str = "Open in browser";

enum State {
    /// Asked for while as many load as may.
    Waiting,
    Loading(Job<(Vec<u8>, Vec2)>),
    Here {
        uri: String,
        bytes: usize,
        size: Vec2,
    },
    Failed(String),
}

struct Picture {
    state: State,
    /// The pass that drew it last.
    seen: u64,
}

#[derive(Default)]
struct Kept {
    pictures: HashMap<String, Picture>,
    loaded: u64,
}

/// What is known of a picture from the web in this pass.
enum Known {
    Nothing,
    Coming,
    Here { uri: String, size: Vec2 },
    Failed(String),
}

type Shared = Arc<Mutex<Kept>>;

fn kept(ctx: &egui::Context) -> Shared {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Shared>(Id::new("markdown-web-pictures"))
            .clone()
    })
}

impl Kept {
    fn ask(&mut self, ctx: &egui::Context, url: &str) {
        let picture = Picture {
            state: State::Waiting,
            seen: ctx.cumulative_pass_nr(),
        };
        self.pictures.insert(url.to_owned(), picture);
        ctx.request_repaint();
    }

    fn look(&mut self, ctx: &egui::Context, url: &str) -> Known {
        let pass = ctx.cumulative_pass_nr();
        let mut loading = 0;
        let mut came = false;
        for picture in self.pictures.values_mut() {
            let State::Loading(job) = &picture.state else {
                continue;
            };
            picture.state = match job.poll() {
                None => {
                    loading += 1;
                    continue;
                }
                Some(Ok((data, size))) => {
                    came = true;
                    self.loaded += 1;
                    // A name of Ruca's own: the address could hold anything.
                    let uri = format!("bytes://web/{}", self.loaded);
                    let bytes = data.len();
                    ctx.include_bytes(uri.clone(), data);
                    State::Here { uri, bytes, size }
                }
                Some(Err(e)) => State::Failed(e.to_string()),
            };
        }
        if came {
            self.make_room(ctx, pass);
        }
        let Some(picture) = self.pictures.get_mut(url) else {
            return Known::Nothing;
        };
        if matches!(picture.state, State::Waiting) && picture.seen + 1 < pass {
            // Its page went away before its turn came. To see the picture again is no click.
            self.pictures.remove(url);
            return Known::Nothing;
        }
        picture.seen = pass;
        match &picture.state {
            State::Waiting => {
                if loading < MAX_LOADING {
                    picture.state = State::Loading(load(ctx, url.to_owned()));
                }
                Known::Coming
            }
            State::Loading(_) => Known::Coming,
            State::Here { uri, size, .. } => Known::Here {
                uri: uri.clone(),
                size: *size,
            },
            State::Failed(why) => Known::Failed(why.clone()),
        }
    }

    /// Lets go of the pictures that were not on a page for longest, never of one that is.
    fn make_room(&mut self, ctx: &egui::Context, pass: u64) {
        loop {
            let sizes = self.pictures.values().map(|picture| match picture.state {
                State::Here { bytes, .. } => bytes,
                _ => 0,
            });
            if sizes.sum::<usize>() <= MAX_BYTES && self.pictures.len() <= MAX_KEPT {
                return;
            }
            let gone = self
                .pictures
                .iter()
                .filter(|(_, picture)| {
                    picture.seen + 1 < pass
                        && matches!(picture.state, State::Here { .. } | State::Failed(_))
                })
                .min_by_key(|(_, picture)| picture.seen)
                .map(|(url, _)| url.clone());
            let Some(gone) = gone.and_then(|url| self.pictures.remove(&url)) else {
                return;
            };
            if let State::Here { uri, .. } = gone.state {
                ctx.forget_image(&uri);
            }
        }
    }
}

fn load(ctx: &egui::Context, url: String) -> Job<(Vec<u8>, Vec2)> {
    #[cfg(test)]
    let web = tests::web(ctx);
    Job::start(ctx, move || {
        #[cfg(not(test))]
        let data = ruca_workspace::web_picture::fetch(&url)?;
        #[cfg(test)]
        let data = web(&url)?;
        let (width, height) = crate::image_decode::web(&data)?;
        Ok((data, egui::vec2(width as f32, height as f32)))
    })
}

/// The web address of a picture, if it is one.
fn web_address(uri: &str) -> Option<Url> {
    let uri = uri.trim();
    if uri.len() > 8192 {
        return None;
    }
    let url = if uri.starts_with("//") {
        Url::parse(&format!("https:{uri}"))
    } else {
        Url::parse(uri)
    };
    url.ok()
        .filter(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
}

/// The host as the network knows it, so one that only looks like another is told apart.
fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Draws a picture, or the line that stands for it. `link` is where a click on it leads.
pub(super) fn show(ui: &mut Ui, image: &Image, link: Option<&str>) {
    let alt: String = image.alt_text.iter().map(|text| text.text()).collect();
    let alt = alt.trim();
    let site = Page::current(ui).map_or(Site::Elsewhere, |page| page.site);
    // One that could not be read has the address, too, but nothing is known under it.
    if site == Site::Workspace
        && image.uri.starts_with("bytes://workspace/")
        && ui.ctx().try_load_bytes(&image.uri).is_ok()
    {
        if let Err(why) = draw(ui, &image.uri, None, image, alt, link) {
            line(
                ui,
                alt,
                link,
                &format!("It cannot be shown. {why}"),
                false,
                &[],
                None,
            );
        }
        return;
    }
    let Some(url) = web_address(&image.uri) else {
        let missing = match site {
            _ if image.uri.starts_with("data:") => {
                "Pictures written into the text itself are not drawn here."
            }
            // The file is named: it opens in the workspace, and pictures of it stand below.
            Site::Chat => return line_of_file(ui, alt, link.unwrap_or(&image.uri)),
            Site::Workspace => "It cannot be read from this workspace.",
            Site::Elsewhere => "Its address does not lead to the web.",
        };
        line(ui, alt, link, missing, false, &[], None);
        return;
    };
    let host = host(&url);
    if url.scheme() != "https" {
        line(ui, alt, link, &host, false, &[BROWSER], Some(&url));
        return;
    }
    // shortcut: no SVG of a stranger, as the renderer here draws no text and has no limit on its
    // work. Draw them once it has both.
    if url.path().to_ascii_lowercase().ends_with(".svg") {
        let note = format!("{host} · SVG pictures from the web are not drawn here.");
        line(ui, alt, link, &note, false, &[BROWSER], Some(&url));
        return;
    }
    let kept = kept(ui.ctx());
    let known = kept.lock().unwrap().look(ui.ctx(), url.as_str());
    let pressed = match known {
        Known::Nothing => line(ui, alt, link, &host, false, &[LOAD], Some(&url)),
        Known::Coming => line(
            ui,
            alt,
            link,
            &format!("Loading from {host}…"),
            true,
            &[],
            None,
        ),
        Known::Here { uri, size } => match draw(ui, &uri, Some(size), image, alt, link) {
            Ok(()) => false,
            Err(why) => {
                let note = format!("{host} · It cannot be shown. {why}");
                line(ui, alt, link, &note, false, &[BROWSER], Some(&url))
            }
        },
        Known::Failed(why) => {
            let note = format!("{host} · {why}");
            line(ui, alt, link, &note, false, &[RETRY, BROWSER], Some(&url))
        }
    };
    if pressed {
        kept.lock().unwrap().ask(ui.ctx(), url.as_str());
    }
}

/// Draws the picture that egui knows as `uri`. Its room is there before it is decoded if its
/// size is known.
fn draw(
    ui: &mut Ui,
    uri: &str,
    size: Option<Vec2>,
    image: &Image,
    alt: &str,
    link: Option<&str>,
) -> Result<(), String> {
    let options = egui::TextureOptions::LINEAR;
    let loaded = ui.ctx().try_load_texture(uri, options, Default::default());
    let (texture, natural) = match loaded.map_err(|e| e.to_string())? {
        TexturePoll::Ready { texture } => (Some(texture.id), texture.size),
        TexturePoll::Pending { .. } => (None, size.unwrap_or(Vec2::splat(24.0))),
    };
    let size = fit(&image.size, natural, ui.max_rect().width());
    let Some(texture) = texture else {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let side = rect.width().min(rect.height()).min(24.0);
        crate::motion::Spinner::new().paint_at(
            ui,
            egui::Rect::from_center_size(rect.center(), Vec2::splat(side)),
        );
        return Ok(());
    };
    let sense = if link.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut shown = ui.add(
        egui::Image::new(SizedTexture::new(texture, size))
            .alt_text(alt)
            .sense(sense),
    );
    if let Some(link) = link {
        shown = shown.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.ctx().accesskit_node_builder(shown.id, |node| {
            node.set_role(egui::accesskit::Role::Link);
            node.set_label(if alt.is_empty() { link } else { alt });
        });
        if shown.has_focus() {
            let edge = (2.0, theme::palette(ui.ctx()).primary);
            ui.painter()
                .rect_stroke(shown.rect, 0, edge, egui::StrokeKind::Inside);
        }
        if shown.clicked() || shown.middle_clicked() {
            follow(ui, link);
        }
    }
    match link {
        Some(link) => tell_address(shown, link),
        None if alt.is_empty() => shown,
        None => shown.on_hover_text(alt),
    };
    Ok(())
}

/// The size to draw a picture at: the one the document asks for, in its own proportions and no
/// wider than there is room.
fn fit(asked: &str, natural: Vec2, room: f32) -> Vec2 {
    let (width, height) = asked.split_once('x').unwrap_or_default();
    let width = match width.strip_suffix('%') {
        Some(share) => share.parse::<f32>().ok().map(|share| share / 100.0 * room),
        None => width.parse().ok(),
    };
    let height = height.parse::<f32>().ok();
    let natural = natural.max(Vec2::splat(1.0));
    let wide = width.map(|width| width / natural.x);
    let high = height.map(|height| height / natural.y);
    let scale = match (wide, high) {
        (Some(wide), Some(high)) => wide.min(high),
        (wide, high) => wide.or(high).unwrap_or(1.0),
    };
    natural * scale.min(room / natural.x)
}

/// Goes where a link around a picture leads, by the rules of the links beside it.
fn follow(ui: &Ui, href: &str) {
    if chat::web_link(href) {
        ui.ctx().open_url(egui::OpenUrl::new_tab(href));
        return;
    }
    match Page::current(ui).map(|page| page.site) {
        Some(Site::Chat) => chat::open_link(ui, href),
        Some(Site::Workspace) => {
            ui.data_mut(|d| d.insert_temp(super::clicked_link(), href.to_owned()));
        }
        Some(Site::Elsewhere) | None => {}
    }
}

/// A picture file that a reply names. It is opened as a link to it is.
fn line_of_file(ui: &mut Ui, alt: &str, href: &str) {
    line(
        ui,
        if alt.is_empty() { href } else { alt },
        Some(href),
        "",
        false,
        &[],
        None,
    );
}

/// The line that stands for a picture which is not here: its text, a note, and what can be done.
/// Tells whether it was asked for.
fn line(
    ui: &mut Ui,
    alt: &str,
    link: Option<&str>,
    note: &str,
    busy: bool,
    actions: &[&str],
    url: Option<&Url>,
) -> bool {
    let room = ui.max_rect().width();
    if ui.available_size_before_wrap().x < room.min(320.0) {
        ui.end_row();
    }
    let p = theme::palette(ui.ctx());
    let mut asked = false;
    Frame::new()
        .stroke((1.0, p.border))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            if Page::current(ui).is_some_and(|page| page.measured(ui)) {
                ui.set_invisible();
            }
            // Room for a button and some words in a narrow column of a table.
            ui.set_max_width(ui.available_width().max(160.0));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.style_mut().interaction.selectable_labels = false;
                if busy {
                    ui.add(crate::motion::Spinner::new().size(14.0));
                } else {
                    let icon = crate::icons::widget(Icon::named("Image"), 14.0, p.muted_foreground);
                    ui.add(icon);
                }
                let short = match alt.char_indices().nth(80) {
                    Some((end, _)) => format!("{}…", &alt[..end]),
                    None => alt.to_owned(),
                };
                let words = RichText::new(short).size(12.0).color(p.foreground);
                let said = match link {
                    Some(href) => {
                        let words = if alt.is_empty() {
                            RichText::new("Open link").size(12.0)
                        } else {
                            words
                        };
                        let link = tell_address(ui.link(words), href);
                        if link.clicked() || link.middle_clicked() {
                            follow(ui, href);
                        }
                        Some(link)
                    }
                    None if alt.is_empty() => None,
                    None => Some(ui.label(words)),
                };
                if let Some(said) = said
                    && alt.chars().nth(80).is_some()
                {
                    said.on_hover_text(alt);
                }
                if !note.is_empty() {
                    ui.label(RichText::new(note).size(12.0).color(p.muted_foreground));
                }
                let name = if alt.is_empty() { "picture" } else { alt };
                for &action in actions {
                    let button = egui::Button::new(action).small();
                    let button = ui.add(button.wrap_mode(egui::TextWrapMode::Extend));
                    button.widget_info(|| {
                        let name = format!("{action}: {name}");
                        WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name)
                    });
                    let button = explain(button, action, url);
                    if button.clicked() {
                        match url {
                            Some(url) if action == BROWSER => {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(url.as_str()));
                            }
                            _ => asked = true,
                        }
                    }
                }
                if let Some(url) = url
                    && controls::small_icon_button(ui, Icon::Copy, "Copy image URL").clicked()
                {
                    toast::copy(ui.ctx(), url.to_string(), "image URL");
                }
            });
        });
    asked
}

fn explain(button: Response, action: &str, url: Option<&Url>) -> Response {
    match url {
        Some(url) if action == LOAD => button.on_hover_text(format!(
            "Asks {} for this picture. It sees your IP address and when you asked, and so does \
             any host it forwards to.",
            host(url)
        )),
        Some(url) if action == BROWSER => button.on_hover_text(url.as_str()),
        _ => button,
    }
}

#[cfg(test)]
pub(crate) mod tests;
