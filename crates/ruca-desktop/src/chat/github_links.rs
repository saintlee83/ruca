//! Orca's card for a GitHub link in a reply, and its line for a pull request that a turn opened.
//! Answers are kept for the session and shared by every chat of the window.
use super::{Turn, appearance, controls, egui, steps::Step};
use crate::{
    github_refresh::OnReturn,
    icons::{self, Icon},
    job::Job,
    theme::{self, Palette},
};
use egui::{Align, Color32, Layout, RichText, Sense, Ui, vec2};
use ruca_workspace::github::{
    badges::Outcome,
    preview::{self, Found, Link, Preview},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The reads that run at a time, and the links whose answers are kept.
const RUNNING: usize = 2;
const KEPT: usize = 200;
// The paces of the Checks panel: while something is awaited, and for what has settled.
const ACTIVE: Duration = Duration::from_secs(30);
const BACKGROUND: Duration = Duration::from_secs(600);

struct Entry {
    job: Option<Job<Found>>,
    /// The last answer, and when it came.
    found: Option<(Instant, Found)>,
    used: Instant,
    on_return: OnReturn,
}

struct Previews {
    read: fn(&Path, &Link) -> Found,
    entries: HashMap<(PathBuf, Link), Entry>,
}

impl Default for Previews {
    fn default() -> Self {
        Self {
            read: preview::find,
            entries: HashMap::new(),
        }
    }
}

type Shared = Arc<Mutex<Previews>>;

impl Previews {
    fn shared(ctx: &egui::Context) -> Shared {
        let id = egui::Id::new("chat-github-previews");
        ctx.data_mut(|data| data.get_temp_mut_or_default::<Shared>(id).clone())
    }

    /// The last answer for a link. Asks when there is none yet, and again once it is as old as
    /// `again` says or the window came back; never when that is `None`.
    fn find(
        &mut self,
        ctx: &egui::Context,
        cwd: &Path,
        link: &Link,
        again: impl Fn(&Found) -> Option<Duration>,
    ) -> Option<Found> {
        let now = Instant::now();
        let mut running = 0;
        for entry in self.entries.values_mut() {
            match entry.job.as_ref().map(Job::poll) {
                Some(None) => running += 1,
                Some(Some(result)) => {
                    entry.job = None;
                    let mut found = result.unwrap_or_default();
                    // A failed read keeps what is known.
                    if found.preview.is_none()
                        && let Some((_, last)) = entry.found.take()
                    {
                        found.preview = last.preview;
                    }
                    entry.found = Some((now, found));
                }
                None => {}
            }
        }
        let key = (cwd.to_owned(), link.clone());
        if !self.entries.contains_key(&key) {
            if running >= RUNNING {
                return None;
            }
            if self.entries.len() >= KEPT {
                let oldest = self.entries.iter().filter(|(_, e)| e.job.is_none());
                let oldest = oldest.min_by_key(|(_, e)| e.used).map(|(key, _)| key);
                if let Some(oldest) = oldest.cloned() {
                    self.entries.remove(&oldest);
                }
            }
        }
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            job: None,
            found: None,
            used: now,
            on_return: OnReturn::default(),
        });
        entry.used = now;
        let wait = match &entry.found {
            None => Some(Duration::ZERO),
            Some((at, found)) => again(found).map(|age| age.saturating_sub(now - *at)),
        };
        if entry.job.is_none()
            && let Some(wait) = wait
        {
            if !wait.is_zero() && !entry.on_return.due(ctx) {
                ctx.request_repaint_after(wait);
            } else if running < RUNNING {
                entry.on_return.started(ctx);
                let (read, cwd, link) = (self.read, cwd.to_owned(), link.clone());
                entry.job = Some(Job::start(ctx, move || Ok(read(&cwd, &link))));
            }
        }
        entry.found.as_ref().map(|(_, found)| found.clone())
    }

    /// The last answer, without asking.
    fn known(&self, cwd: &Path, link: &Link) -> Option<Found> {
        let entry = self.entries.get(&(cwd.to_owned(), link.clone()))?;
        entry.found.as_ref().map(|(_, found)| found.clone())
    }
}

fn look(preview: &Preview, p: &Palette) -> (Icon, Color32) {
    match (preview.pull, preview.state) {
        (true, "Merged") => (Icon::named("GitMerge"), p.link),
        (true, "Closed") => (Icon::named("GitPullRequestClosed"), p.destructive),
        (true, "Draft") => (Icon::named("GitPullRequestDraft"), p.muted_foreground),
        (true, _) => (Icon::GitPullRequest, p.status_success),
        (false, "Completed") => (Icon::CircleCheck, p.link),
        (false, "Duplicate") => (Icon::Copy, p.muted_foreground),
        (false, "Not planned") => (Icon::named("CircleSlash"), p.muted_foreground),
        (false, "Closed") => (Icon::named("CircleX"), p.muted_foreground),
        (false, _) => (Icon::CircleDot, p.status_success),
    }
}

/// Orca's words for the checks of an open pull request. One without checks has none.
fn checks(preview: &Preview, p: &Palette) -> Option<(&'static str, Color32)> {
    match preview.checks? {
        Outcome::Passing => Some(("Checks passing", p.status_success)),
        Outcome::Failing => Some(("Checks failing", p.destructive)),
        Outcome::Pending => Some(("Checks pending", p.status_warning)),
        Outcome::None => None,
    }
}

fn small(ui: &mut Ui, text: impl Into<String>, ink: Color32) {
    ui.label(RichText::new(text).size(12.0).color(ink));
}

fn mark(ui: &mut Ui, icon: Icon, ink: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
    let rect = egui::Rect::from_center_size(rect.center(), vec2(13.0, 13.0));
    icons::paint(ui.painter(), rect, icon, ink);
}

fn dot(ui: &mut Ui, ink: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, ink);
}

fn card(ui: &mut Ui, link: &Link, preview: &Preview) {
    let p = theme::palette(ui.ctx());
    let quiet = p.muted_foreground;
    ui.set_width(360.0);
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
    ui.horizontal(|ui| {
        mark(ui, Icon::Github, quiet);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (icon, ink) = look(preview, &p);
            small(ui, preview.state, ink);
            mark(ui, icon, ink);
            if let Some((words, ink)) = checks(preview, &p) {
                small(ui, words, quiet);
                dot(ui, ink);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let number = format!("#{}", link.number);
                let number =
                    controls::truncated(ui, &number, theme::mono(12.0), quiet, f32::INFINITY);
                let room = ui.available_width() - number.size().x - 6.0;
                let repo = link.repository();
                let repo = controls::truncated(ui, repo, theme::sans(12.0), quiet, room);
                ui.label(repo);
                ui.label(number);
            });
        });
    });
    let mut title = egui::text::LayoutJob::simple(
        preview.title.clone(),
        theme::sans(14.0),
        p.foreground,
        ui.available_width(),
    );
    title.wrap.max_rows = 2;
    ui.label(title);
    if !preview.pull && !preview.labels.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for label in preview.labels.iter().take(4) {
                let text = controls::truncated(ui, label, theme::sans(11.0), quiet, 320.0);
                egui::Frame::new()
                    .stroke((1.0, p.border))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(6, 1))
                    .show(ui, |ui| ui.label(text));
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        let updated = preview.updated.as_ref().and_then(|time| {
            let time = time.parse::<jiff::Timestamp>().ok()?;
            let age = crate::blame::now() - time.as_second();
            Some(format!("updated {}", crate::blame::ago(age)))
        });
        let comments = (!preview.pull).then(|| match preview.comments {
            1 => "1 comment".to_owned(),
            count => format!("{count} comments"),
        });
        let facts = [preview.author.clone(), updated, comments];
        let facts = facts.into_iter().flatten().collect::<Vec<_>>();
        small(ui, facts.join(" · "), quiet);
        for (sign, count, ink) in [
            ('+', preview.additions, p.git_added),
            ('-', preview.deletions, p.git_deleted),
        ] {
            if count > 0 {
                small(ui, format!("{sign}{count}"), ink);
            }
        }
    });
}

/// How old an answer may be before the card of a link is read again.
fn card_age(found: &Found) -> Duration {
    match &found.preview {
        Some(preview) if preview.checks != Some(Outcome::Pending) => BACKGROUND,
        _ => ACTIVE,
    }
}

/// Shows the card of a GitHub link that is hovered or has the keyboard. A link that cannot be
/// read has none. Tells whether it shows one.
pub(super) fn peek(ui: &Ui, response: &egui::Response, cwd: &Path, href: &str) -> bool {
    let ctx = ui.ctx();
    let Some(link) = Link::parse(href) else {
        return false;
    };
    // Find lays a reply out a second time, disabled.
    if !ui.is_enabled() || !(response.has_focus() || egui::Tooltip::should_show_tooltip(response)) {
        return false;
    }
    let previews = Previews::shared(ctx);
    let found = previews
        .lock()
        .unwrap()
        .find(ctx, cwd, &link, |found| Some(card_age(found)));
    let Some(preview) = found.and_then(|found| found.preview) else {
        return false;
    };
    let p = theme::palette(ctx);
    let said = checks(&preview, &p).map_or("", |(words, _)| words);
    ctx.accesskit_node_builder(response.id, |node| {
        node.set_description(format!("{}. {}. {said}", preview.title, preview.state));
    });
    egui::Tooltip::for_widget(response)
        .width(360.0)
        .show(|ui| card(ui, &link, &preview));
    true
}

/// The pull requests of a turn's steps, its subagents' among them.
fn addresses<'a>(steps: &'a [Step], found: &mut Vec<&'a str>) {
    for step in steps {
        for url in &step.pulls {
            if !found.contains(&url.as_str()) {
                found.push(url);
            }
        }
        if let Some(agent) = &step.agent {
            addresses(&agent.steps, found);
        }
    }
}

/// When a pull request that a turn opened is read again: soon while its checks run, or have yet
/// to appear on a new one, and never once it is merged or closed.
fn again(found: &Found, new: bool) -> Option<Duration> {
    let Some(preview) = &found.preview else {
        return Some(BACKGROUND);
    };
    let awaited = match preview.checks {
        Some(Outcome::Pending) => true,
        Some(Outcome::None) => new,
        _ => false,
    };
    let open = found.own && matches!(preview.state, "Open" | "Draft");
    open.then_some(if awaited { ACTIVE } else { BACKGROUND })
}

/// Orca's `Opened app#3 · title` line for each pull request a turn opened in the repository of
/// its workspace, with its checks. `cards` lets the line show its card too.
pub(super) fn opened(ui: &mut Ui, turn: &Turn, cwd: &Path, now_ms: u64, cards: bool) {
    let mut urls = vec![];
    addresses(&turn.steps, &mut urls);
    if urls.is_empty() {
        return;
    }
    let since = now_ms.saturating_sub(turn.finished_ms.unwrap_or(now_ms));
    let new = u128::from(since) < BACKGROUND.as_millis();
    let previews = Previews::shared(ui.ctx());
    for url in urls {
        let Some(link) = Link::parse(url) else {
            continue;
        };
        let place = egui::Rect::from_min_size(ui.cursor().min, vec2(1.0, 24.0));
        let found = {
            let mut previews = previews.lock().unwrap();
            // Only a line on screen asks.
            if ui.is_rect_visible(place) {
                previews.find(ui.ctx(), cwd, &link, |found| again(found, new))
            } else {
                previews.known(cwd, &link)
            }
        };
        // The command may have worked in another repository, or printed another's address.
        if let Some(found) = found.filter(|found| found.own) {
            line(ui, &link, found.preview.as_ref(), cwd, cards);
        }
    }
}

fn line(ui: &mut Ui, link: &Link, preview: Option<&Preview>, cwd: &Path, cards: bool) {
    let p = appearance::palette(ui);
    let quiet = p.muted_foreground;
    let font = appearance::activity_font(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (icon, ink) = preview.map_or((Icon::GitPullRequest, quiet), |item| look(item, &p));
        mark(ui, icon, ink);
        let repo = link.repository().rsplit('/').next().unwrap_or_default();
        let name = format!("Opened {repo}#{}", link.number);
        let name = controls::truncated(ui, &name, font.clone(), quiet, ui.available_width());
        let url = link.url();
        let response = ui.hyperlink_to(name, &url);
        if cards {
            peek(ui, &response, cwd, &url);
        }
        let Some(preview) = preview else {
            return;
        };
        let status = match preview.state {
            "Merged" | "Closed" => Some((preview.state, ink)),
            _ => checks(preview, &p),
        };
        let status = status.map(|(words, ink)| {
            let words = controls::truncated(ui, words, theme::sans(12.0), quiet, f32::INFINITY);
            (words, ink)
        });
        let room = ui.available_width()
            - status
                .as_ref()
                .map_or(0.0, |(words, _)| words.size().x + 20.0);
        let title = format!("· {}", preview.title);
        ui.label(controls::truncated(ui, &title, font, p.foreground, room));
        if let Some((words, ink)) = status {
            dot(ui, ink);
            ui.label(words);
        }
    });
}

#[cfg(test)]
pub(super) mod tests;
