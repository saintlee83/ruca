//! What automations did not do, said wherever the user is: that none starts any more, that one
//! could not start, and that one waits for its last run.
use super::{View, paused_notice, runs, simplified_path};
use crate::{
    Desktop, activity::ThreadKey, chat::hidden, notify, sidebar::now_ms, status_bar, toast,
};
use eframe::egui;
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        schedule::{Dispatch, Pause, PauseReason, Trouble, What},
    },
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const PAUSED: &str = "automations-paused";
const RESUME: &str = "automations-resume";
const SHOW: &str = "automations-show";
const NEWS: &str = "automations-news";
/// How often one says so that fails to start each time, or works for hours each time.
const AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
/// As much of an automation's name as a notice shows, which can be 200 characters long.
const NAME: usize = 60;

pub(super) struct News {
    /// Runs claimed before this were seen, or not, when Ruca was open last.
    since: u64,
    /// When the pause began that the card was shown for.
    paused: Option<u64>,
    /// The run each automation was last told of, and when: apart for one that could not start and
    /// for one that still works.
    told: HashMap<(Uuid, bool), (Uuid, Instant)>,
    /// What the notice in the window says.
    shown: Vec<Trouble>,
}

impl Default for News {
    fn default() -> Self {
        Self {
            since: now_ms(),
            paused: None,
            told: HashMap::new(),
            shown: Vec::new(),
        }
    }
}

impl News {
    /// Follows a clock that was set back: runs since then have earlier times.
    pub(super) fn since(&mut self) -> u64 {
        self.since = self.since.min(now_ms());
        self.since
    }

    /// Once for each run, and not for each of many that go alike.
    fn tells(&mut self, trouble: &Trouble) -> bool {
        let again = !matches!(trouble.what, What::NotStarted { again: false });
        let works = matches!(trouble.what, What::StillWorks { .. });
        let tell = self
            .told
            .get(&(trouble.schedule, works))
            .is_none_or(|(run, at)| *run != trouble.run && (!again || at.elapsed() >= AGAIN));
        if tell {
            let told = (trouble.run, Instant::now());
            self.told.insert((trouble.schedule, works), told);
        }
        tell
    }
}

/// The name in a notice. An agent can have given it.
fn quoted(name: &str) -> String {
    let mut shown = hidden::reveal(name);
    if let Some((end, _)) = shown.char_indices().nth(NAME) {
        shown.truncate(end);
        shown.push('…');
    }
    format!("“{shown}”")
}

/// What to say of an automation that is due and of which something stored cannot be read.
pub(super) fn unread(chats: &Chats, run: &Dispatch) -> Option<String> {
    let why = run.unread()?.trim_end_matches('.');
    let name = match chats.schedule_by_id(run.schedule) {
        Ok(job) => quoted(&job.name),
        Err(_) => "An automation".to_owned(),
    };
    Some(format!(
        "{name} is due but cannot start: {why}. Other automations go on. Look at it in Automations."
    ))
}

/// A title, and what happened with what to do about it.
fn words(troubles: &[Trouble]) -> (String, String) {
    if let [Trouble { name, what, .. }] = troubles {
        let name = quoted(name);
        return match what {
            What::NotStarted { .. } => (
                "An automation could not start".into(),
                format!("{name} could not start. Its last run says why."),
            ),
            What::StillWorks { since_ms } => (
                "An automation waits".into(),
                format!(
                    "{name} is due since {}, but its last run still works. Look at that run, or stop it there.",
                    runs::stamp(*since_ms)
                ),
            ),
        };
    }
    let names: Vec<_> = troubles.iter().map(|t| quoted(&t.name)).collect();
    let listed = names[..names.len().min(3)].join(", ");
    let more = match names.len() {
        0..=3 => String::new(),
        n => format!(" and {} more", n - 3),
    };
    (
        format!("{} automations need a look", names.len()),
        format!(
            "{listed}{more}: the last run could not start, or still works though the next is due."
        ),
    )
}

impl Desktop {
    /// Whether this is an automation, no chat, that a notification was about.
    pub(crate) fn told_of_automation(&self, id: Uuid) -> bool {
        let mut told = self.automations.news.told.keys();
        told.any(|(automation, _)| *automation == id)
    }

    /// Says that no automation starts by itself any more, unless the user chose that. The card
    /// stays until it is closed, once for each time that happens.
    pub(super) fn automations_paused(&mut self, ctx: &egui::Context, pause: Option<Pause>) {
        let Some(pause) = pause.filter(|pause| pause.reason != PauseReason::Operator) else {
            self.automations.news.paused = None;
            toast::dismiss(ctx, PAUSED);
            return;
        };
        if self.automations.news.paused.replace(pause.since) == Some(pause.since) {
            return;
        }
        let text = paused_notice(pause.reason);
        let action = Some(("Resume automations".to_owned(), RESUME));
        let card = toast::Card {
            quiet: Some(("Show automations".to_owned(), SHOW)),
            ..Default::default()
        };
        let title = "Automations stopped";
        toast::card(ctx, PAUSED, title, text, action, card, f64::INFINITY);
        let s = &self.settings;
        if s.notifications && s.notify_complete && !status_bar::foreground(ctx) {
            notify::send(ctx, "Ruca", text, &s.notify_sound, s.notify_volume, None);
        }
    }

    /// The same comes with every pass, and is said once.
    pub(super) fn automation_unread(&mut self, unread: Option<String>) {
        if self.automations.unread != unread {
            self.automations.unread = unread;
            if let Some(why) = &self.automations.unread {
                self.error = Some(why.clone());
            }
        }
    }

    /// Says of each automation once that it could not start, or that it waits for its last run.
    pub(super) fn automation_troubles(&mut self, ctx: &egui::Context, troubles: Vec<Trouble>) {
        let news = &mut self.automations.news;
        if !toast::showing(ctx, NEWS) {
            news.shown.clear();
        }
        let before = news.shown.len();
        // One that waited has started since.
        news.shown.retain(|old| {
            matches!(old.what, What::NotStarted { .. }) || troubles.iter().any(|t| t.run == old.run)
        });
        let mut fresh = troubles;
        fresh.retain(|trouble| news.tells(trouble));
        let s = &self.settings;
        fresh.retain(|trouble| {
            let path = simplified_path(&trouble.workspace);
            let muted = |key| s.muted_workspaces.iter().any(|m| m == key);
            s.notify_complete
                && !path.to_str().is_some_and(muted)
                && (s.notify_hidden || !self.in_hidden_project(path))
                && s.bots.notifies(&self.sessions, trouble.run, "failed")
        });
        let shown = &mut self.automations.news.shown;
        if fresh.is_empty() && shown.len() == before {
            return;
        }
        shown.retain(|old| fresh.iter().all(|t| t.schedule != old.schedule));
        shown.extend(fresh.iter().cloned());
        if shown.is_empty() {
            return toast::dismiss(ctx, NEWS);
        }
        let (title, detail) = words(shown);
        toast::action(ctx, title, detail, "Show", NEWS, f64::INFINITY);
        if let Some(first) = fresh.first()
            && !status_bar::foreground(ctx)
        {
            let path = simplified_path(&first.workspace).to_owned();
            let place = path.file_name().unwrap_or(path.as_os_str()).to_owned();
            let about = ThreadKey::Chat(first.schedule);
            self.announce(ctx, &[(words(&fresh).1, place, path, about, true)]);
        }
    }

    /// Follows the buttons of both.
    pub(super) fn follow_automation_notices(&mut self, ctx: &egui::Context) {
        let mut show = toast::acted(ctx, SHOW);
        if toast::acted(ctx, RESUME) {
            let resumed = self.sessions.chats().and_then(|chats| {
                // Someone paused them on purpose since the card came: the page says so.
                let chosen = (chats.scheduler_status()?)
                    .is_some_and(|pause| pause.reason == PauseReason::Operator);
                if !chosen {
                    chats.resume_scheduler_state()?;
                }
                Ok(chosen)
            });
            match resumed {
                Ok(chosen) => show |= chosen,
                Err(e) => {
                    self.error = Some(format!("Automations: {e}"));
                    self.automations.news.paused = None;
                }
            }
            // What is due starts now, not at the next pass.
            self.dispatched_at = None;
            self.automations.read_at = None;
        }
        if show {
            self.page = crate::Page::Automations;
            self.automations.view = View::Automations;
        }
        if toast::acted(ctx, NEWS)
            && let Some(first) = self.automations.news.shown.first()
        {
            self.open_automation(first.schedule);
        }
    }
}

#[cfg(test)]
mod tests;
