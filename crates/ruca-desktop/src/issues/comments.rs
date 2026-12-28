//! What the comments on the page of a pull request, in the Checks panel and on the page of an
//! issue share: the line over each, a text that GitHub hides, and the edits of your own ones.

use super::details::Draft;
use crate::{
    blame, browser, controls,
    icons::Icon,
    job::Job,
    theme, toast,
    unsent::{Unsent, kept},
};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::{
    issues::Remote,
    people::{
        Item,
        comments::{self as people, Shown},
    },
    pull_details::{
        Collection,
        marks::{LIMIT, Note},
    },
    timeline::Timeline,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Long enough for every view on screen, and a read that began before, to take in a saved text.
const SHARED: Duration = Duration::from_secs(60);

/// Where a comment stands, and its ID there.
pub(crate) type Key = (Collection, u64);

#[cfg(test)]
pub(crate) type Fake = Arc<dyn Fn(&Shown, &str) -> std::io::Result<Value> + Send + Sync>;

/// Whether GitHub says that an app wrote this. A person can have any other name.
pub(crate) fn bot(item: &Value) -> bool {
    let user = &item["user"];
    user["type"] == "Bot" || (user["login"].as_str()).is_some_and(|login| login.ends_with("[bot]"))
}

/// GitHub gives the comments of a deleted account to "ghost".
pub(crate) fn author(item: &Value) -> &str {
    item["user"]["login"].as_str().unwrap_or("ghost")
}

/// When a comment was written or a review was submitted.
pub(crate) fn written(item: &Value) -> &str {
    let at = item["submitted_at"].as_str();
    at.or(item["created_at"].as_str()).unwrap_or_default()
}

fn body(item: &Value) -> &str {
    item["body"].as_str().unwrap_or_default()
}

/// Where GitHub shows a comment on the `page` of its pull request or issue.
fn link(page: &str, (source, id): Key) -> String {
    let anchor = match source {
        Collection::Comments => "issuecomment-",
        Collection::Reviews => "pullrequestreview-",
        Collection::Threads | Collection::Files => "discussion_r",
    };
    format!("{page}#{anchor}{id}")
}

/// How long ago that was, with the exact local time under the pointer.
pub(super) fn when(ui: &mut Ui, time: &str) {
    let Ok(at) = time.parse::<jiff::Timestamp>() else {
        ui.weak(time);
        return;
    };
    let exact = || {
        at.to_zoned(jiff::tz::TimeZone::system())
            .strftime("%A, %B %-d, %Y, %H:%M:%S %:z")
            .to_string()
    };
    let ago = ui.weak(blame::ago(blame::now() - at.as_second()));
    ui.ctx()
        .accesskit_node_builder(ago.id, |node| node.set_description(exact()));
    ago.on_hover_ui(|ui| drop(ui.label(exact())));
}

/// The line over a comment on `page`: who wrote it, `about` it, when, and a menu with its link.
/// Returns whether its text is to be edited, which only its `own` author is offered.
pub(crate) fn heading(
    ui: &mut Ui,
    item: &Value,
    about: &str,
    (page, key): (&str, Key),
    own: bool,
) -> bool {
    let name = author(item);
    let mut edit = false;
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("@{name}"));
        if bot(item) {
            let fill = theme::palette(ui.ctx()).secondary;
            ui.label(RichText::new("bot").size(11.0).background_color(fill));
        }
        if !about.is_empty() {
            ui.label(about);
        }
        when(ui, written(item));
        let label = format!("Actions for the {} by @{name}", key.0.said());
        let button = controls::small_icon_button(ui, Icon::Ellipsis, &label);
        // Not the button's own ID, which changes when a refresh adds something above it.
        let menu = ui.id().with(("comment-actions", key));
        egui::Popup::menu(&button).id(menu).show(|ui| {
            let link = link(page, key);
            if controls::menu_item(ui, Icon::ExternalLink, "Open in browser").clicked() {
                browser::open_external(ui.ctx(), &link);
            }
            if controls::menu_item(ui, Icon::Copy, "Copy link").clicked() {
                toast::copy(ui.ctx(), link, "GitHub link");
            }
            let label = format!("Edit {}", key.0.said());
            edit = own && controls::menu_item(ui, Icon::Pencil, &label).clicked();
        });
    });
    edit
}

/// Says that GitHub hides a comment, with a button for its text. Returns whether that is shown,
/// as is the text of every other comment. `opened` has those that were, by node ID.
pub(crate) fn unfolded(
    ui: &mut Ui,
    note: Option<&Note>,
    node: &str,
    opened: &mut HashSet<String>,
) -> bool {
    let Some(reason) = note.and_then(|note| note.hidden.as_deref()) else {
        return true;
    };
    let open = opened.contains(node);
    ui.horizontal_wrapped(|ui| {
        ui.weak(match reason {
            "" => "Hidden on GitHub.".to_owned(),
            reason => format!("Hidden on GitHub as {reason}."),
        });
        let label = if open { "Hide comment" } else { "Show comment" };
        if ui.small_button(label).clicked() && !opened.remove(node) {
            opened.insert(node.to_owned());
        }
    });
    open
}

/// What GitHub says of the comments on the page of an issue, and what happened between them,
/// which is read after them.
#[derive(Default)]
pub(super) struct Notes {
    pub known: HashMap<String, Note>,
    pub timeline: Timeline,
    /// The comments were read since the events were asked for.
    due: bool,
    /// The comments asked for since the page was read.
    asked: HashSet<String>,
    reading: Option<Job<people::Notes>>,
    error: Option<String>,
}

impl Notes {
    /// Everything is asked for again, because the comments were read again.
    pub fn again(&mut self) {
        *self = Self {
            known: std::mem::take(&mut self.known),
            timeline: std::mem::take(&mut self.timeline),
            due: true,
            ..Default::default()
        };
    }

    pub fn poll(&mut self, ctx: &egui::Context, path: &Path, item: &Item, comments: &[Value]) {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok((read, timeline)) => {
                    self.known.extend(read);
                    if let Some(timeline) = timeline {
                        self.timeline = timeline;
                    }
                }
                Err(error) => self.error = Some(error.to_string()),
            }
            ctx.request_repaint();
        }
        if self.reading.is_some() || self.error.is_some() {
            return;
        }
        let missing: Vec<_> = comments
            .iter()
            .filter_map(|comment| comment["node_id"].as_str())
            .filter(|node| !self.asked.contains(*node))
            .take(LIMIT)
            .map(str::to_owned)
            .collect();
        let events = std::mem::take(&mut self.due);
        if missing.is_empty() && !events {
            return;
        }
        self.asked.extend(missing.iter().cloned());
        let (path, item) = (path.to_owned(), item.clone());
        self.reading = Some(Job::start(ctx, move || item.notes(&path, &missing, events)));
    }

    /// Why nothing can be edited, over the comments.
    pub fn problem(&mut self, ui: &mut Ui) {
        let Some(error) = &self.error else { return };
        ui.weak(format!(
            "Could not read which of these comments are yours and what happened between them. {error}"
        ));
        if controls::ghost_button(ui, true, "Read them again").clicked() {
            self.again();
        }
    }
}

struct Edit {
    draft: Draft,
    /// The view whose menu opened this. The Checks panel can show the same comment.
    focus: Option<egui::Id>,
    /// The text on GitHub that is being replaced.
    pending: Option<(String, Job<Value>)>,
    error: Option<String>,
}

struct Saved {
    at: Instant,
    key: Key,
    before: String,
    after: Value,
}

/// The comments of one pull request or issue that are being edited, and the texts that GitHub
/// confirmed lately.
#[derive(Default)]
pub(crate) struct Edits {
    open: BTreeMap<Key, Edit>,
    saved: Vec<Saved>,
    #[cfg(test)]
    pub fake: Option<Fake>,
}

/// The edits on the `page` of a pull request. They live in the window's memory, so that it and
/// the Checks panel agree and a refresh keeps them.
pub(crate) fn edits(ctx: &egui::Context, path: &Path, page: &str) -> Arc<Mutex<Edits>> {
    let id = egui::Id::new(("comment-edits", path, page));
    kept(ctx, id, page)
}

impl Unsent for Edits {
    fn unsent(&self, page: &str, places: &mut Vec<String>) {
        if self.unsent().next().is_some() {
            places.push(page.to_owned());
        }
    }
}

impl Edits {
    pub fn sending(&self) -> bool {
        self.open.values().any(|edit| edit.pending.is_some())
    }

    #[cfg(test)]
    pub fn uploading(&mut self, key: Key, images: super::images::Images) {
        self.open.get_mut(&key).unwrap().draft.editor.images = images;
    }

    pub fn has(&self, key: Key) -> bool {
        self.open.contains_key(&key)
    }

    /// The changed texts that GitHub does not have.
    pub fn unsent(&self) -> impl Iterator<Item = &str> {
        let edits = self.open.values().map(|edit| &edit.draft);
        edits
            .filter(|draft| draft.changed())
            .map(|draft| draft.editor.text.as_str())
    }

    /// Collects finished sends.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let saved = &mut self.saved;
        self.open.retain(|key, edit| {
            let Some(result) = (edit.pending.as_ref()).and_then(|(_, job)| job.poll()) else {
                return true;
            };
            let before = edit.pending.take().map(|(before, _)| before);
            ctx.request_repaint();
            match result {
                Ok(mut item) => {
                    saved.push(Saved {
                        at: Instant::now(),
                        key: *key,
                        before: before.unwrap_or_default(),
                        after: item["body"].take(),
                    });
                    false
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    true
                }
            }
        });
        saved.retain(|saved| saved.at.elapsed() < SHARED);
    }

    /// Puts what was saved here in the place of the text it replaced, also in rows that were
    /// read before that. Another text is a newer one. Reports whether a text is another now.
    pub fn apply(&self, source: Collection, rows: &mut [Value]) -> bool {
        // An edit and the one that took it back both apply, again and again.
        let mut first = BTreeMap::new();
        for saved in self.saved.iter().filter(|saved| saved.key.0 == source) {
            let row = rows.iter_mut().find(|row| row["id"] == saved.key.1);
            if let Some(row) = row.filter(|row| body(row) == saved.before) {
                first.entry(saved.key.1).or_insert(&saved.before);
                row["body"] = saved.after.clone();
            }
        }
        !first.is_empty()
            && rows
                .iter()
                .filter_map(|row| Some((row, first.get(&row["id"].as_u64()?)?)))
                .any(|(row, before)| body(row) != **before)
    }

    /// Opens the editor of a comment, which the `view` then gives the keyboard to.
    pub fn begin(&mut self, key: Key, item: &Value, view: egui::Id) {
        let edit = self.open.entry(key).or_insert_with(|| Edit {
            draft: Draft::new(body(item)),
            focus: None,
            pending: None,
            error: None,
        });
        edit.focus = Some(view);
    }

    /// The editor in the place of the text of `comment`. False if none is open.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        markdown: &mut CommonMarkCache,
        path: &Path,
        item: &Item,
        (key, comment): (Key, &Value),
    ) -> bool {
        let Some(edit) = self.open.get_mut(&key) else {
            return false;
        };
        let latest = body(comment);
        let busy = edit.pending.is_some();
        if !busy && edit.draft.original != latest {
            let text = &mut edit.draft.editor.text;
            if *text == edit.draft.original {
                // In the same field, which can have the keyboard.
                latest.clone_into(text);
                latest.clone_into(&mut edit.draft.original);
            } else if text.trim_end() == latest.trim_end() && !edit.draft.editor.images.sending() {
                // A lost answer left an error that the text on GitHub has settled.
                self.open.remove(&key);
                return false;
            }
        }
        let name = key.0.said();
        let hint = format!("Text of the {name}");
        let field = ui
            .push_id(("comment-edit", key), |ui| {
                edit.draft.editor.show(ui, markdown, busy, &hint)
            })
            .inner;
        if let Some(field) = field.as_ref().filter(|_| edit.focus == Some(ui.id())) {
            edit.focus = None;
            field.request_focus();
        }
        if let Some(error) = &edit.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
        let ready = !busy && edit.draft.editor.valid(false);
        // An item of a project takes nothing from another account than the one that read it.
        if let Item::Issue(_, Remote::Project, access) = item {
            edit.draft.editor.images.account = access.clone();
        }
        let (save, cancel) = ui
            .add_enabled_ui(!busy, |ui| {
                (edit.draft).actions(ui, ("GitHub", name), latest, ready, |ui, editor| {
                    editor.attach(ui, path, item.repository(), field, !busy);
                    ui.weak(format!("GitHub · {}#{}", item.repository(), item.number()));
                    if busy {
                        crate::motion::spinner(ui);
                        ui.weak("Saving…");
                    }
                })
            })
            .inner;
        if save {
            let shown = Shown {
                source: key.0,
                id: key.1,
                node: comment["node_id"].as_str().unwrap_or_default().to_owned(),
                text: latest.to_owned(),
            };
            #[cfg(test)]
            let fake = self.fake.clone();
            edit.send(
                ui.ctx(),
                path,
                item,
                shown,
                #[cfg(test)]
                fake,
            );
        } else if cancel {
            self.open.remove(&key);
        }
        true
    }

    /// The edits of comments that are not `here`, so that no text is lost out of sight.
    pub fn others(&mut self, ui: &mut Ui, source: Collection, here: impl Fn(u64) -> bool) {
        let p = theme::palette(ui.ctx());
        let name = source.said();
        self.open.retain(|key, edit| {
            if key.0 != source || here(key.1) {
                return true;
            }
            let card = controls::card(p.card, p.border).inner_margin(12);
            card.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong(format!("Unsent edit of {name} #{}", key.1));
                ui.weak(format!("This {name} is not here, or no longer on GitHub."));
                if let Some(error) = &edit.error {
                    ui.colored_label(p.destructive, error);
                }
                let text = &edit.draft.editor.text;
                ui.label(text);
                ui.horizontal_wrapped(|ui| {
                    if edit.pending.is_some() {
                        crate::motion::spinner(ui);
                        ui.weak("Saving…");
                        return true;
                    }
                    if ui.button("Copy text").clicked() {
                        toast::copy(ui.ctx(), text.as_str(), "text");
                    }
                    !controls::ghost_button(ui, true, "Cancel edit").clicked()
                })
                .inner
            })
            .inner
        });
    }
}

impl Edit {
    fn send(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        item: &Item,
        shown: Shown,
        #[cfg(test)] fake: Option<Fake>,
    ) {
        let (path, item, worker) = (path.to_owned(), item.clone(), ctx.clone());
        let (before, after) = (shown.text.clone(), self.draft.editor.text.clone());
        self.error = None;
        let job = Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = item.edit_comment(&path, &shown, &after);
            #[cfg(test)]
            let result = {
                let _ = path;
                fake.expect("a test must not reach GitHub")(&shown, &after)
            };
            // Reported from here because the user may have left this page.
            let name = shown.source.said();
            let place = format!("{} #{}", item.repository(), item.number());
            toast::info(
                &worker,
                match &result {
                    Ok(_) => format!("Your {name} was changed"),
                    Err(_) => format!("The change to your {name} was not confirmed · {place}"),
                },
            );
            result
        });
        self.pending = Some((before, job));
    }
}

#[cfg(test)]
mod tests;
