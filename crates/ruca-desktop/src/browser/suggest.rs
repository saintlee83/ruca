//! What the address bar offers while the user types, as Orca's: pages this window has shown, the
//! workspace's other browser tabs and the servers it runs. As with the page zoom, nothing of a
//! private page is stored: the pages are forgotten with the window. What is typed goes nowhere
//! before Enter, and Enter goes to what the field shows, whatever the list does meanwhile.
use super::{Browser, ENGINES, Uuid, external::web_url, search_address, typed};
use crate::{
    Desktop, Tab, controls,
    icons::{self, Icon},
    search::fold,
    tabs::Tabs,
    theme,
};
use eframe::egui::{
    self, Context, Event, EventFilter, Id, Key, LayerId, Modifiers, Order, Rect, Response,
    RichText, Sense, TextEdit, Ui, pos2, vec2,
};
use ruca_sessions::chat::memory::credential_like;
use std::{path::Path, time::Instant};
use url::{Position, Url, form_urlencoded};

/// Orca's limits: rows in the list, pages kept, and the longest text that is looked up.
const ROWS: usize = 8;
const PAGES: usize = 1000;
const LONGEST: usize = 2 * 1024;

/// A page that can be offered. One that this window has not shown, of a tab or a server, has no
/// time and no count.
#[derive(Clone)]
struct Visit {
    url: Url,
    title: String,
    /// The title as it is compared.
    folded: String,
    count: u32,
    at: Option<Instant>,
}

impl Visit {
    fn new(url: Url, title: &str) -> Self {
        Self {
            url,
            title: title.to_owned(),
            folded: fold(title),
            count: 0,
            at: None,
        }
    }

    /// Orca's order: the start of the site, elsewhere in it, the title, the rest of the address.
    fn tier(&self, query: &str) -> Option<u8> {
        let host = &self.url[Position::BeforeHost..Position::AfterPort];
        let host = if query.starts_with("www.") {
            host
        } else {
            bare(host)
        };
        let address = self.url.as_str().to_lowercase();
        if host.starts_with(query) || query.contains("://") && address.starts_with(query) {
            Some(0)
        } else if host.contains(query) {
            Some(1)
        } else if self.folded.contains(query) {
            Some(2)
        } else {
            address.contains(query).then_some(3)
        }
    }

    /// Orca's weight of a page: a point for each visit, and one for each hour the last one is
    /// short of a day old.
    fn weight(&self, now: Instant) -> f64 {
        let hours = self.at.map_or(f64::INFINITY, |at| {
            now.saturating_duration_since(at).as_secs_f64() / 3600.0
        });
        f64::from(self.count.min(50)) + (24.0 - hours).max(0.0)
    }
}

fn bare(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// Whether a part of an address looks like it holds a secret, such as a sign-in's code, a token
/// or the signature of a link that needs no sign-in.
fn secret(part: &str) -> bool {
    form_urlencoded::parse(part.as_bytes()).any(|(name, value)| {
        if one_time(&name) || one_time(&value) {
            return true;
        }
        if value.is_empty() {
            return credential_like(&name);
        }
        // `#/route?code=…` is one name to the parser.
        let short = name.rsplit(['?', '/', ';']).next().unwrap_or_default();
        let short = short.to_ascii_lowercase().replace(['-', '_'], "");
        credential_like(&format!("{name}={value}"))
            || value.starts_with("eyJ")
            || ["auth", "code", "credential", "jwt", "key", "otp", "pass"]
                .into_iter()
                .chain(["passwd", "pwd", "session", "sessionid", "sid"])
                .chain(["sig", "signature", "ticket"])
                .any(|word| short.ends_with(word))
    })
}

/// Whether a path leads from a word such as `reset` or `invite` to a token, as the links do
/// that work once.
fn one_time(path: &str) -> bool {
    let parts = path.split('/');
    parts.clone().zip(parts.skip(1)).any(|(name, value)| {
        let name = name.to_ascii_lowercase();
        let long = value.len() >= 16 && value.bytes().any(|b| b.is_ascii_digit());
        value.starts_with("eyJ")
            || long
                && ["activat", "confirm", "invit", "magic", "password"]
                    .into_iter()
                    .chain(["reset", "token", "verif"])
                    .any(|word| name.contains(word))
    })
}

/// The address as it may be offered again: a web page's, without a user name or password, and
/// cut after the path when what follows looks like a secret. A path with one is not kept at all.
fn kept(url: &Url) -> Option<Url> {
    let mut url = web_url(url.as_str())?;
    if secret(url.path()) {
        return None;
    }
    if [url.query(), url.fragment()]
        .into_iter()
        .flatten()
        .any(secret)
    {
        url.set_query(None);
        url.set_fragment(None);
    }
    Some(url)
}

/// The page that `tab` shows, as it may be offered.
fn page_of(tabs: &Tabs, tab: &Tab, links: &Browser) -> Option<Url> {
    kept(&Url::parse(tabs.web_address(tab, links)?).ok()?)
}

fn visits() -> Id {
    Id::new("browser-visits")
}

/// Remembers that the page at `url` was shown, or with a `title`, what a page that was shown
/// calls itself. A page can repeat its address there, with the secret in it.
pub(super) fn remember(ctx: &Context, url: &Url, title: Option<&str>) {
    let Some(url) = kept(url) else { return };
    let copied = |title: &str| title.split(['?', '#']).skip(1).any(secret);
    if title.is_some_and(|title| credential_like(title) || copied(title)) {
        return;
    }
    ctx.data_mut(|data| {
        let visits = data.get_temp_mut_or_default::<Vec<Visit>>(visits());
        let known = visits.iter().position(|visit| visit.url == url);
        if let Some(title) = title {
            if let Some(at) = known {
                title.clone_into(&mut visits[at].title);
                visits[at].folded = fold(title);
            }
            return;
        }
        let mut visit = match known {
            Some(at) => visits.remove(at),
            None => Visit::new(url, ""),
        };
        visit.count += 1;
        visit.at = Some(Instant::now());
        if visits.len() == PAGES {
            visits.remove(0);
        }
        visits.push(visit);
    });
}

/// What `text` is completed to when it is the start of the page's address, as in Orca: the site
/// while a site is typed, and past it the whole address. Never anything that Enter would search
/// for, or that leads to another site.
fn completion(text: &str, page: &Url, engine: &str) -> Option<(String, Url)> {
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let scheme = text.find("://").map(|at| at + 3);
    let from = scheme.unwrap_or(0);
    let path = text[from..].find('/').map(|at| from + at);
    let end = if path.is_some() {
        Position::AfterFragment
    } else {
        Position::AfterPort
    };
    let whole = &page[..end];
    let rest = &page[Position::BeforeHost..end];
    let forms = if scheme.is_some() {
        [whole, whole]
    } else {
        [bare(rest), rest]
    };
    // Upper and lower case are the same in a site's name, and not in what follows it.
    let site = path.unwrap_or(text.len());
    let form = forms.into_iter().find(|form| {
        form.get(..site)
            .is_some_and(|start| start.eq_ignore_ascii_case(&text[..site]))
            && form[site..].starts_with(&text[site..])
    })?;
    let full = format!("{text}{}", &form[text.len()..]);
    let target = typed(&full, engine).ok()?;
    let same = if path.is_some() {
        target == *page
    } else {
        target.scheme() == page.scheme()
            && target.port_or_known_default() == page.port_or_known_default()
            && target.host_str().map(bare) == page.host_str().map(bare)
    };
    (same && full.len() > text.len()).then_some((full, target))
}

/// One line of the list.
struct Row {
    url: Url,
    title: String,
    detail: String,
    icon: Icon,
    /// The other tab of this workspace that shows the page.
    tab: Option<String>,
    /// What Enter makes of the text, rather than a page.
    own: bool,
}

impl Row {
    fn height(&self) -> f32 {
        if self.detail.is_empty() { 30.0 } else { 40.0 }
    }
}

/// The rows for `text`, and what the field is completed to if it may `complete`. The first row
/// says where Enter goes. Without a text they are the last pages.
fn rows(
    text: &str,
    engine: &str,
    visits: &[Visit],
    tabs: &[(Url, String)],
    servers: &[u16],
    complete: bool,
    now: Instant,
) -> (Vec<Row>, Option<String>) {
    if text.len() > LONGEST {
        return Default::default();
    }
    let query = fold(text.trim());
    // `https://` or `localhost:` is no address yet. All pages are listed after those it fits, or
    // the page under the list would come back for these few letters.
    let begun = query.trim_end_matches('/').ends_with(':') && !query.contains(char::is_whitespace);
    let more: Vec<Visit> = tabs
        .iter()
        .map(|(url, _)| Visit::new(url.clone(), ""))
        .chain(servers.iter().filter_map(|port| {
            let url = Url::parse(&format!("http://localhost:{port}/")).ok()?;
            Some(Visit::new(url, "Dev server"))
        }))
        .collect();
    let mut found: Vec<_> = visits
        .iter()
        .chain(&more)
        .filter_map(|visit| {
            if query.is_empty() {
                return Some((0, 0.0, visit));
            }
            let tier = visit.tier(&query).or(begun.then_some(4))?;
            Some((tier, visit.weight(now), visit))
        })
        .collect();
    found.sort_by(|(tier, weight, visit), (other, less, second)| {
        tier.cmp(other)
            .then(less.total_cmp(weight))
            .then(second.at.cmp(&visit.at))
            .then(visit.url.cmp(&second.url))
    });
    let mut pages: Vec<&Visit> = Vec::with_capacity(ROWS);
    for (.., visit) in found {
        if pages.len() == ROWS {
            break;
        }
        if pages.iter().all(|page| page.url != visit.url) {
            pages.push(visit);
        }
    }
    let row = |url: Url, title: String, detail: String, icon, own| Row {
        // Only the embedded page is in its tab. Elsewhere it has a window of its own.
        tab: tabs
            .iter()
            .find(|(open, _)| cfg!(target_os = "macos") && *open == url)
            .map(|(_, key)| key.clone()),
        url,
        title,
        detail,
        icon,
        own,
    };
    let words = text.trim();
    let action = (!words.is_empty())
        .then(|| typed(words, engine).ok())
        .flatten()
        .map(|url| {
            let (detail, icon) = if url == search_address(words, engine) {
                let name = ENGINES.iter().find(|(key, _)| *key == engine);
                let name = name.map_or("Google", |(_, name)| name);
                (format!("{name} Search"), Icon::Search)
            } else {
                (String::new(), Icon::Globe)
            };
            row(url, words.to_owned(), detail, icon, true)
        });
    // Orca completes to a page that was visited, not to one that is merely there.
    // A text that is the address of such a page already stays as it is. A search has a detail.
    let known =
        |row: &Row| row.detail.is_empty() && visits.iter().any(|visit| visit.url == row.url);
    let complete = complete && !action.as_ref().is_some_and(known);
    let completed = pages
        .iter()
        .filter(|page| complete && page.count > 0)
        .find_map(|page| completion(text, &page.url, engine));
    let (first, last, completed) = match completed {
        Some((full, url)) => {
            let last = action.filter(|row| row.url != url);
            let first = row(url, full.clone(), String::new(), Icon::Globe, true);
            (Some(first), last, Some(full))
        }
        None => (action, None, None),
    };
    let mut rows: Vec<Row> = first.into_iter().collect();
    for page in pages {
        if rows.len() + usize::from(last.is_some()) == ROWS {
            break;
        }
        if rows.iter().chain(&last).all(|row| row.url != page.url) {
            let address = page.url.to_string();
            let (title, detail) = if page.title.is_empty() {
                (address, String::new())
            } else {
                (page.title.clone(), address)
            };
            rows.push(row(page.url.clone(), title, detail, Icon::Globe, false));
        }
    }
    rows.extend(last);
    (rows, completed)
}

enum Choice {
    Go(Url),
    NewTab(Url),
    /// The key of the tab, and the page if that tab is gone.
    Switch(String, Url),
}

/// The list under one address bar. It is open while it has rows.
#[derive(Default)]
pub(super) struct Suggest {
    rows: Vec<Row>,
    /// What the user typed, which Escape brings back.
    typed: String,
    /// What the field was completed to, with the added part selected.
    completed: Option<String>,
    /// The row the arrow keys are at, whose address is in the field.
    pick: Option<usize>,
    /// The arrow keys moved, and the row has to come into view.
    moved: bool,
    /// Tab went on to the row's Switch to tab.
    button: bool,
    chosen: Option<Choice>,
    /// The text changed, or the list was asked for, and whether the field may be completed.
    asked: Option<bool>,
    servers: Vec<u16>,
}

impl Suggest {
    pub(super) fn open(&self) -> bool {
        !self.rows.is_empty()
    }

    /// The row the keys act on: where the arrow keys are, or what Enter does.
    fn here(&self) -> Option<usize> {
        self.pick.or_else(|| self.rows.first()?.own.then_some(0))
    }

    fn button_here(&self) -> bool {
        self.here().is_some_and(|at| self.rows[at].tab.is_some())
    }

    /// Takes the keys that belong to the list before the field is drawn and reads them. Home,
    /// End and all others stay the field's.
    pub(super) fn keys(&mut self, ui: &Ui, field: Id, text: &mut String) {
        let take = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        if !ui.input(|i| i.modifiers.is_none()) {
            if self.button && take(Modifiers::SHIFT, Key::Tab) {
                self.button = false;
            }
            return;
        }
        let down = take(Modifiers::NONE, Key::ArrowDown);
        let up = take(Modifiers::NONE, Key::ArrowUp);
        if !self.open() {
            if down || up {
                self.asked = Some(false);
            }
            return;
        }
        // A letter of this frame is not in the field yet, and these rows are not for it.
        let typed = |event: &Event| matches!(event, Event::Text(_) | Event::Paste(_));
        if ui.input(|i| i.events.iter().any(typed)) {
            return;
        }
        if take(Modifiers::NONE, Key::Escape) {
            text.clone_from(&self.typed);
            select(ui.ctx(), field, usize::MAX, text);
            *self = Self::default();
            return;
        }
        if down || up {
            // The first row says what the text does already, so the arrow keys go past it.
            let (first, end) = (usize::from(self.rows[0].own), self.rows.len());
            let next = match self.pick {
                None if down => Some(first),
                None => Some(end - 1),
                Some(at) if down => Some(at + 1),
                Some(at) => at.checked_sub(1),
            };
            self.pick = next.filter(|at| (first..end).contains(at));
            (self.moved, self.button) = (true, false);
            let mut from = usize::MAX;
            match (self.pick, &self.completed) {
                (Some(at), _) if !self.rows[at].own => {
                    self.rows[at].url.as_str().clone_into(text);
                }
                (None, Some(full)) => {
                    from = self.typed.chars().count();
                    text.clone_from(full);
                }
                _ => text.clone_from(&self.typed),
            }
            select(ui.ctx(), field, from, text);
        }
        if self.button {
            if take(Modifiers::NONE, Key::Enter)
                && let Some(row) = self.here().map(|at| &self.rows[at])
                && let Some(tab) = &row.tab
            {
                self.chosen = Some(Choice::Switch(tab.clone(), row.url.clone()));
            }
        } else if self.button_here() && take(Modifiers::NONE, Key::Tab) {
            self.button = true;
        }
    }

    /// Follows what the keys did in the field, which was just drawn.
    pub(super) fn follow(&mut self, field: &Response, text: &str, composing: bool) {
        if field.gained_focus() {
            // The user was elsewhere since.
            *self = Self::default();
        }
        let state = TextEdit::load_state(&field.ctx, field.id);
        let Some(range) = state.and_then(|state| state.cursor.char_range()) else {
            return;
        };
        let end = text.chars().count();
        let (a, b) = (range.primary.index, range.secondary.index);
        if field.changed() {
            // Only what is typed at the end is completed: not a deletion, a paste, an undo or a
            // syllable that is still being composed.
            let last = field.ctx.input(|i| {
                let mut events = i.events.iter().rev();
                events.find_map(|event| match event {
                    Event::Text(_) => Some(true),
                    Event::Paste(_) | Event::Key { pressed: true, .. } => Some(false),
                    _ => None,
                })
            });
            let typing = !composing && a == end && b == end;
            *self = Self {
                asked: Some(typing && last == Some(true)),
                ..Self::default()
            };
        } else if self.pick.is_none()
            && self.completed.is_some()
            && (a.min(b), a.max(b)) != (self.typed.chars().count(), end)
        {
            // Moving the caret takes the completion for typed.
            self.completed = None;
            text.clone_into(&mut self.typed);
        }
    }

    /// Adds the servers that were found since at the end, so that no row moves away from under
    /// the pointer.
    fn join(&mut self, text: &str, servers: &[u16], engine: &str) {
        let (late, _) = rows(text, engine, &[], &[], servers, false, Instant::now());
        for row in late {
            let known = self.rows.iter().any(|at| at.url == row.url);
            if self.rows.len() < ROWS && !row.own && !known {
                self.rows.push(row);
            }
        }
        servers.clone_into(&mut self.servers);
    }

    fn list(&mut self, ui: &mut Ui) -> Option<Choice> {
        let p = theme::palette(ui.ctx());
        let here = self.here();
        let moved = std::mem::take(&mut self.moved);
        let mut choice = None;
        for (at, row) in self.rows.iter().enumerate() {
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), row.height()));
            let id = ui.id().with((row.url.as_str(), row.own));
            // The keyboard stays in the field, so Tab must not stop at the rows.
            let hit = ui.interact(rect, id, Sense::CLICK);
            let label = if row.detail.is_empty() {
                row.title.clone()
            } else {
                format!("{}, {}", row.title, row.detail)
            };
            if here == Some(at) {
                let list = ui.id().with("suggestions");
                let count = self.rows.len();
                match &row.tab {
                    Some(_) if self.button => {
                        let label = format!("Switch to tab: {}", row.title);
                        controls::say_row(ui, list, &label, at, count);
                    }
                    _ => controls::say_row(ui, list, &label, at, count),
                }
            }
            hit.widget_info(|| {
                let kind = egui::WidgetType::SelectableLabel;
                egui::WidgetInfo::selected(kind, true, here == Some(at), &label)
            });
            if here == Some(at) {
                ui.painter().rect_filled(rect, 6, p.accent);
                controls::marked_edge(ui, rect);
                if moved {
                    hit.scroll_to_me(None);
                }
            } else if hit.hovered() {
                ui.painter().rect_filled(rect, 6, p.hover(p.popover));
            }
            let middle = rect.center().y;
            let icon = Rect::from_center_size(pos2(rect.left() + 17.0, middle), vec2(14.0, 14.0));
            icons::paint(ui.painter(), icon, row.icon, p.muted_foreground);
            let mut right = rect.right() - 8.0;
            if let Some(tab) = &row.tab {
                let place = rect.with_max_x(right).with_min_x(right - 96.0);
                let mut side = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt((id, "switch"))
                        .max_rect(place)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                let button = egui::Button::new(RichText::new("Switch to tab").size(12.0))
                    .sense(Sense::CLICK)
                    .selected(here == Some(at) && self.button);
                let button = side.add(button);
                controls::name(&button, &format!("Switch to tab: {}", row.title));
                if button.clicked() {
                    choice = Some(Choice::Switch(tab.clone(), row.url.clone()));
                }
                right = button.rect.left() - 8.0;
            }
            let left = rect.left() + 34.0;
            let title = middle - if row.detail.is_empty() { 0.0 } else { 8.0 };
            let (font, ink) = (theme::sans(13.0), p.foreground);
            let title = pos2(left, title);
            controls::text(ui, title, right - left, &row.title, font, ink);
            if !row.detail.is_empty() {
                let (font, ink) = (theme::sans(11.5), p.muted_foreground);
                let detail = pos2(left, middle + 9.0);
                controls::text(ui, detail, right - left, &row.detail, font, ink);
            }
            if hit.clicked_with_open_in_background() {
                choice = Some(Choice::NewTab(row.url.clone()));
            } else if hit.clicked() {
                choice = Some(Choice::Go(row.url.clone()));
            }
        }
        choice
    }
}

/// Whether all of a field's `text` is selected.
#[cfg(target_os = "macos")]
pub(super) fn all_selected(ctx: &Context, field: Id, text: &str) -> bool {
    let range = TextEdit::load_state(ctx, field).and_then(|state| state.cursor.char_range());
    range.is_some_and(|range| {
        let (a, b) = (range.primary.index, range.secondary.index);
        (a.min(b), a.max(b)) == (0, text.chars().count())
    })
}

/// Selects the end of a field's text from the character `from`, or puts the caret there.
pub(super) fn select(ctx: &Context, field: Id, from: usize, text: &str) {
    use egui::text::{CCursor, CCursorRange};
    let end = text.chars().count();
    let mut state = TextEdit::load_state(ctx, field).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(from.min(end)),
        CCursor::new(end),
    )));
    state.store(ctx, field);
}

impl Browser {
    /// Draws the list under the address bar of `pane` and tells what was chosen in it.
    fn offer(&mut self, ui: &Ui, pane: Rect, tabs: &[(Url, String)]) -> Option<Choice> {
        let ctx = ui.ctx();
        let field = ctx.read_response(self.address_input?)?;
        let list = LayerId::new(Order::Foreground, field.id.with("suggestions"));
        let (active, press, shift) = ui.input(|i| {
            let press = i.pointer.any_pressed().then(|| i.pointer.interact_pos());
            (i.focused, press.flatten(), i.modifiers.shift)
        });
        // A press in the list leaves the keyboard in the field, and the list open.
        if self.suggest.open()
            && !field.has_focus()
            && press.is_some_and(|at| ctx.layer_id_at(at) == Some(list))
        {
            field.request_focus();
        }
        if !field.has_focus() || !active {
            self.suggest = Suggest::default();
            return None;
        }
        // The address of the page in view is no search: what was open last is offered.
        let shown = self.committed.as_ref().map(Url::as_str);
        let looked_up = |text| if shown == Some(text) { "" } else { text };
        if let Some(complete) = self.suggest.asked.take() {
            let text = looked_up(&self.url);
            let (rows, completed) = ctx.data_mut(|data| {
                let visits = data.get_temp_mut_or_default::<Vec<Visit>>(visits());
                let (engine, now) = (&self.engine, Instant::now());
                rows(text, engine, visits, tabs, &self.servers, complete, now)
            });
            self.suggest = Suggest {
                rows,
                typed: self.url.clone(),
                servers: self.servers.clone(),
                ..Suggest::default()
            };
            if let Some(full) = completed {
                select(ctx, field.id, self.url.chars().count(), &full);
                self.url.clone_from(&full);
                self.suggest.completed = Some(full);
                // The field shows it in this frame already, before an Enter can come.
                ctx.request_discard("complete the address");
            }
        } else if self.suggest.open() && self.suggest.servers != self.servers {
            let typed = self.suggest.typed.clone();
            self.suggest
                .join(looked_up(&typed), &self.servers, &self.engine);
        }
        ctx.accesskit_node_builder(field.id, |node| node.set_expanded(self.suggest.open()));
        if !self.suggest.open() {
            return None;
        }
        // Wide enough to read, so from a narrow pane it reaches over the one beside it.
        let window = ctx.screen_rect();
        let width = field.rect.width().max(280.0).min(window.width() - 8.0);
        let left = field.rect.left().min(pane.right() - 4.0 - width);
        let left = left.max(pane.left() + 4.0);
        let left = left.min(window.right() - 4.0 - width);
        let top = field.rect.bottom() + 4.0;
        let gaps = (self.suggest.rows.len() - 1) as f32;
        let height = self.suggest.rows.iter().map(Row::height).sum::<f32>() + gaps;
        let height = height.min(pane.bottom() - top - 14.0).max(30.0);
        let mut choice = self.suggest.chosen.take();
        egui::Area::new(list.id)
            .order(list.order)
            .fixed_pos(pos2(left, top))
            .constrain(false)
            .sense(Sense::hover())
            .show(ctx, |ui| {
                let frame = controls::dialog_frame(ctx).inner_margin(4);
                frame.show(ui, |ui| {
                    ui.set_width(width - 10.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    // Pinned both ways: a list that grows would get last frame's height.
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .min_scrolled_height(height)
                        .show(ui, |ui| choice = choice.take().or(self.suggest.list(ui)));
                });
            });
        // egui moves the focus on these keys before `keys` can take them.
        let button = self.suggest.button_here() && !self.address_composing;
        let filter = EventFilter {
            tab: button && self.suggest.button == shift,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ctx.memory_mut(|memory| memory.set_focus_lock_filter(field.id, filter));
        choice
    }
}

impl Desktop {
    /// Offers addresses under the address bar of a tab that was just drawn in `pane`.
    pub(super) fn address_suggestions(
        &mut self,
        ui: &Ui,
        pane: Rect,
        workspace: &Path,
        id: Option<Uuid>,
    ) {
        let ctx = ui.ctx();
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let own = id.map_or(Tab::Browser, Tab::BrowserPage).key();
        let shown = id.map_or(Some(&self.browser), |id| tabs.browser_pages.get(id));
        let mut open = Vec::new();
        if shown.is_some_and(|browser| browser.suggest.asked.is_some()) {
            // As in Orca, only the tabs of this workspace, in both of its groups.
            let others = tabs.list.iter().filter(|tab| tab.key() != own);
            open.extend(
                others.filter_map(|tab| Some((page_of(tabs, tab, &self.browser)?, tab.key()))),
            );
        }
        let browser = of(tabs, &mut self.browser, id);
        let Some(choice) = browser.offer(ui, pane, &open) else {
            return;
        };
        browser.suggest = Suggest::default();
        browser.error = None;
        if let Some(field) = browser.address_input {
            ctx.memory_mut(|memory| memory.surrender_focus(field));
        }
        ctx.request_repaint();
        // The tab is in view already, and stays where it is when that is beside another one.
        let go = |browser: &mut Browser, url| {
            let done = browser.go(url, ctx);
            browser.reveal = false;
            done
        };
        let done = match choice {
            Choice::Go(url) => go(browser, url),
            Choice::Switch(key, url) => {
                // The tab that is left shows its own page's address again.
                browser.url = browser.address().unwrap_or_default().to_owned();
                // It may have closed or gone on to another page since the list was drawn.
                if let Some(index) = tabs.index_of(&key)
                    && page_of(tabs, &tabs.list[index], &self.browser).as_ref() == Some(&url)
                {
                    tabs.focus(index);
                    return;
                }
                go(of(tabs, &mut self.browser, id), url)
            }
            Choice::NewTab(url) => {
                let engine = &self.settings.search_engine;
                let page = tabs.browser_pages.create(url.as_str(), engine, ctx);
                page.map(|page| {
                    let at = tabs.index_of(&own);
                    let second = at.is_some_and(|at| tabs.in_group(at));
                    // The tab this one is shown beside is drawn next, by its position.
                    let at = at.filter(|at| tabs.beside() != Some(*at));
                    tabs.insert_in_group(Tab::BrowserPage(page), second, at);
                })
            }
        };
        if let Err(error) = done {
            self.error = Some(error.to_string());
        }
    }
}

/// The browser of a tab: a page of its own, or the one that links open in.
fn of<'a>(tabs: &'a mut Tabs, links: &'a mut Browser, id: Option<Uuid>) -> &'a mut Browser {
    match id {
        Some(id) => tabs.browser_pages.open(id),
        None => links,
    }
}

#[cfg(test)]
mod tests;
