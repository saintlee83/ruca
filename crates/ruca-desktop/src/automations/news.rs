//! What automations did not do, said wherever the user is: that none starts any more, that one
//! could not start, and that one waits for its last run.
use super::{View, paused_notice};
use crate::{Desktop, activity::ThreadKey, notify, sidebar::now_ms, status_bar, toast};
use eframe::egui;
use ruca_sessions::{
    Uuid,
    chat::schedule::{Pause, PauseReason, Trouble, What},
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

pub(super) struct News {
    /// Runs claimed before this were seen, or not, when Ruca was open last.
    since: u64,
    /// When the pause began that the card was shown for.
    paused: Option<u64>,
    /// The run each automation was last told of, and when.
    told: HashMap<Uuid, (Uuid, Instant)>,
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
        let tell = self
            .told
            .get(&trouble.schedule)
            .is_none_or(|(run, at)| *run != trouble.run && (!again || at.elapsed() >= AGAIN));
        if tell {
            let told = (trouble.run, Instant::now());
            self.told.insert(trouble.schedule, told);
        }
        tell
    }
}

/// A title, and what happened with what to do about it.
fn words(troubles: &[Trouble]) -> (String, String) {
    if let [Trouble { name, what, .. }] = troubles {
        return match what {
            What::NotStarted { .. } => (
                "An automation could not start".into(),
                format!("“{name}” could not start. Its last run says why."),
            ),
            What::StillWorks { since_ms } => (
                "An automation waits".into(),
                format!(
                    "“{name}” was due {} ago, but its last run still works. Look at that run, or stop it there.",
                    crate::chat::ago(*since_ms, now_ms())
                ),
            ),
        };
    }
    let names: Vec<_> = troubles.iter().map(|t| format!("“{}”", t.name)).collect();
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
        self.automations.news.told.contains_key(&id)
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
            let path = &trouble.workspace;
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
            let path = first.workspace.clone();
            let place = path.file_name().unwrap_or(path.as_os_str()).to_owned();
            let about = ThreadKey::Chat(first.schedule);
            self.announce(ctx, &[(words(&fresh).1, place, path, about, true)]);
        }
    }

    /// Follows the buttons of both.
    pub(super) fn follow_automation_notices(&mut self, ctx: &egui::Context) {
        if toast::acted(ctx, RESUME) {
            let resumed = self
                .sessions
                .chats()
                .and_then(|c| c.resume_scheduler_state());
            if let Err(e) = resumed {
                self.error = Some(format!("Automations: {e}"));
                self.automations.news.paused = None;
            }
            // What is due starts now, not at the next pass.
            self.dispatched_at = None;
            self.automations.read_at = None;
        }
        if toast::acted(ctx, SHOW) {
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
