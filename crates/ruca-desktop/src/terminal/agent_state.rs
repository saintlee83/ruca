//! What a pane's agent says it is doing, in place of a guess from what it prints.

use super::Terminal;
use crate::agent_list::transcripts::resume;
use ruca_sessions::{
    Uuid,
    agent_report::{OPENCODE, Report, State, TERMINAL_AGENT},
    chat::Provider,
    resources,
};
use std::time::{Duration, Instant};

/// A working agent draws its progress all the time. One quiet for this long has stopped
/// without a word, unless it answers a single prompt without drawing.
pub(crate) const LAPSE: Duration = Duration::from_secs(120);
/// After a key it is soon plain whether that interrupted it, which no hook tells.
const INTERRUPTED: Duration = Duration::from_secs(5);

/// What is known of the session of its own that a terminal's agent has open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgentSession {
    pub agent: &'static str,
    /// The agent's ID for it. Without one it can be any session the agent finds in its folder.
    pub id: Option<String>,
    /// Then it is none from before this time: the agent was started on a new one.
    since_ms: u64,
}

impl AgentSession {
    /// By what the agent itself said last. Gemini says that it went to another session only with
    /// the next prompt, so its word counts only while `kept`: it was started by the window, and no
    /// line typed since sent it to another one.
    pub(crate) fn told(agent: &'static str, report: Option<&Report>, kept: bool) -> Self {
        let report = report.filter(|_| kept || agent != "gemini");
        Self {
            agent,
            id: report.and_then(|report| report.conversation.clone()),
            since_ms: 0,
        }
    }

    pub(crate) fn is(&self, agent: &str, id: &str) -> bool {
        self.agent == agent && self.id.as_deref() == Some(id)
    }

    /// Whether it is not known which one it is, and it can be one that began at this time.
    pub(crate) fn may_be(&self, agent: &str, created_ms: u64) -> bool {
        // Not every history says when it began.
        self.agent == agent && self.id.is_none() && (created_ms == 0 || created_ms >= self.since_ms)
    }
}

pub(super) struct Reported {
    report: Option<Report>,
    /// The setting is on: a report from before it was turned off says nothing.
    pub on: bool,
    codex_threads: bool,
    at: Instant,
    /// It stopped holding, and what is drawn later does not bring it back.
    over: bool,
    /// When the user last typed.
    pub typed: Option<Instant>,
    /// A question came up since the last ask.
    asked: bool,
    /// The process of a [`TERMINAL_AGENT`] that was started by hand in a shell.
    by_hand: Option<(u32, u64)>,
}

impl Default for Reported {
    fn default() -> Self {
        Self {
            report: None,
            on: true,
            codex_threads: false,
            at: Instant::now(),
            over: false,
            typed: None,
            asked: false,
            by_hand: None,
        }
    }
}

impl Reported {
    /// The state that still holds.
    fn state(&mut self, output: Option<Instant>) -> Option<State> {
        let state = self.report.as_ref().filter(|_| self.on)?.state;
        self.over |= match state {
            // The answer is a key. What it prints next tells the rest.
            State::Waiting => !self.tells_all() && self.typed_since(),
            _ => self.lapses(output).is_some_and(|at| Instant::now() >= at),
        };
        (!self.over).then_some(state)
    }

    /// Whether the agent tells of every answer and interruption, as OpenCode's plugin does.
    fn tells_all(&self) -> bool {
        self.report.as_ref().is_some_and(|r| r.agent == OPENCODE)
    }

    fn typed_since(&self) -> bool {
        self.typed.is_some_and(|at| at > self.at)
    }

    /// When its word that it works holds no more, if nothing else comes.
    pub(super) fn lapses(&self, output: Option<Instant>) -> Option<Instant> {
        let report = self.report.as_ref().filter(|_| self.on && !self.over)?;
        if report.state != State::Working || self.tells_all() {
            return None;
        }
        let quiet_since = output.map_or(self.at, |at| at.max(self.at));
        Some(
            quiet_since
                + if self.typed_since() {
                    INTERRUPTED
                } else {
                    LAPSE
                },
        )
    }
}

impl Terminal {
    /// Takes in a new report, and tells the state its agent is in and whether that is news.
    pub(super) fn reported(&mut self) -> Option<(State, bool)> {
        if self.ended {
            return None;
        }
        let mut new = None;
        // A message typed in its chat must not reach another conversation or a question.
        if let Some(told) = self.session.told(self.chat_visible()) {
            self.reported.report = told
                .report
                .filter(|report| report.agent != TERMINAL_AGENT || self.reported.codex_threads);
            new = told.news;
            if new.is_some() {
                // When it was written: a key pressed since then has answered it.
                self.reported.at = told.written;
                self.reported.over = false;
            }
        }
        // The hooks tell the conversation name, but only Codex's own
        // terminal report knows exactly when a question was answered.
        if (self.agent() == Some(TERMINAL_AGENT) || self.runs_by_hand())
            && let Some(said) = self.session.take_said()
        {
            return Some(said);
        }
        let state = self.reported.state(self.session.output_at)?;
        Some((state, new == Some(true)))
    }

    /// Notes when something new happened here, which is how Activity orders it. What only its
    /// output tells changes with each burst, so that moves it no more than once a minute.
    pub(super) fn time_news(&mut self, news: bool, moved: bool, reported: Option<(State, bool)>) {
        let now = crate::sidebar::now_ms();
        if self.changed_ms.is_none() && matches!(reported, Some((_, false))) {
            // It was so before this window came.
            let age = self.reported.at.elapsed().as_millis() as u64;
            self.changed_ms = Some(now.saturating_sub(age));
        } else if news
            || moved
                && (reported.is_some()
                    || self.changed_ms.is_none_or(|at| now.abs_diff(at) >= 60_000))
        {
            self.changed_ms = Some(now);
        }
    }

    /// Whether what was said in this shell comes from an agent that runs in it. The processes are
    /// looked through once for each word of an agent that is not known yet.
    fn runs_by_hand(&mut self) -> bool {
        if self.agent().is_some() || self.session.said().is_none() {
            self.reported.by_hand = None;
            return false;
        }
        let known = self.reported.by_hand;
        if known.is_none_or(|(pid, born)| resources::birth(pid) != Some(born)) {
            let found = self
                .session
                .with(|session| Ok(resources::find_programs(session, TERMINAL_AGENT)));
            self.reported.by_hand = found.ok().and_then(|found| found.first().copied());
            if self.reported.by_hand.is_none() {
                self.session.forget_said();
            }
        }
        self.reported.by_hand.is_some()
    }

    /// The state the pane's agent told last, whether or not it still holds.
    pub(super) fn last_word(&self) -> Option<State> {
        let said = self
            .session
            .said()
            .filter(|_| self.running_agent() == Some(TERMINAL_AGENT));
        said.or_else(|| {
            self.reported
                .report
                .as_ref()
                .filter(|_| self.reported.on)
                .map(|r| r.state)
        })
    }

    /// Whether the pane's agent waits for a prompt, by the last thing it said. One that never
    /// says anything can be asking for a password just as well.
    pub(super) fn at_prompt(&self) -> bool {
        matches!(self.last_word(), Some(State::Idle | State::Done))
    }

    /// As [`Self::at_prompt`], or it has said nothing so far: many agents never do, or only
    /// from their first turn on.
    pub(super) fn may_take_a_prompt(&self) -> bool {
        self.last_word().is_none() || self.at_prompt()
    }

    /// Orca's Agent needs input: whether its agent asked the user something since the last ask.
    pub fn asked(&mut self) -> bool {
        std::mem::take(&mut self.reported.asked)
    }

    pub(super) fn ask(&mut self) {
        self.reported.asked = true;
    }

    /// Whether the pane waits for the user: its program rang, or its agent asks something.
    pub fn needs_you(&self) -> bool {
        self.rung || self.waiting
    }

    /// The agent the pane was started with, or else one that was started by hand in its shell
    /// and still runs.
    pub fn running_agent(&self) -> Option<&'static str> {
        let reported = self.reported.report.as_ref();
        let reported = reported.filter(|_| self.reported.on && !self.ended);
        let by_hand = self.reported.by_hand.filter(|_| !self.ended);
        self.agent()
            .or(by_hand.map(|_| TERMINAL_AGENT))
            .or(reported.map(|report| report.agent))
    }

    /// The session its agent has open, by its own word or else by the command it was started
    /// with. None while no agent is known to run here.
    pub(crate) fn agent_session(&self) -> Option<AgentSession> {
        let agent = self.running_agent().filter(|_| !self.ended)?;
        let report = self.reported.report.as_ref();
        let report = report.filter(|report| self.reported.on && report.agent == agent);
        let kept = self.conversation && self.agent().is_some();
        let mut open = AgentSession::told(agent, report, kept);
        // OpenCode that reports without naming one shows its start page or a menu.
        if open.id.is_none() && kept && (agent != OPENCODE || report.is_none()) {
            let argv = self.argv.as_deref().unwrap_or_default();
            let followed = self.session_title.as_ref().map(|follow| follow.id());
            open.id = (self.provider_session.or(followed))
                .map(|id| id.to_string())
                .or_else(|| resume::named(agent, argv));
            if !resume::takes_up(agent, argv) {
                open.since_ms = self.created_ms;
            }
        }
        Some(open)
    }

    /// The conversation for which a history file can name the tab.
    pub(super) fn told_conversation(&self) -> Option<Uuid> {
        self.told_chat()
            .filter(|(provider, ..)| matches!(provider, Provider::Claude | Provider::Codex))
            .and_then(|(_, id, _)| id.parse().ok())
    }

    /// The conversation an agent whose history a chat can show says it has open here, and its
    /// report. One that another agent runs is not the pane's.
    pub(super) fn told_chat(&self) -> Option<(Provider, String, Report)> {
        let report = self.reported.report.clone()?;
        let provider = match report.agent {
            "claude" => Provider::Claude,
            "copilot" => Provider::Copilot,
            "gemini" => Provider::Gemini,
            TERMINAL_AGENT => Provider::Codex,
            OPENCODE => Provider::OpenCode,
            _ => return None,
        };
        let own = self.running_agent() == Some(report.agent);
        let id = report.conversation.clone()?;
        (own && self.reported.on && !self.ended).then_some((provider, id, report))
    }

    /// Why its agent has to be left alone. What it last asked counts until it says something
    /// else, whatever was typed: Enter would accept what it still offers.
    pub(super) fn occupied(&mut self) -> Option<&'static str> {
        let last = self.reported.report.as_ref()?.state;
        let state = self.reported.state(self.session.output_at);
        if last == State::Waiting {
            Some(
                "The agent asked you something. Answer it in the terminal. If you turned it down there, send your next message there too.",
            )
        } else if state == Some(State::Working) {
            Some("The agent is working. Wait until it is done.")
        } else {
            None
        }
    }

    pub(crate) fn follow_agent(&mut self, on: bool, codex_threads: bool) {
        let codex = on && codex_threads;
        self.session.follow_codex_threads(codex);
        if self.reported.codex_threads && !codex {
            // Preserve any warning about a different session before the
            // corresponding report and its title are removed.
            self.forget_reported_codex();
            let codex_report = self
                .reported
                .report
                .as_ref()
                .is_some_and(|report| report.agent == TERMINAL_AGENT);
            if codex_report {
                self.reported.report = None;
            }
            if (codex_report || self.agent() == Some(TERMINAL_AGENT)) && self.told.take().is_some()
            {
                self.session_title = None;
            }
        }
        self.reported.on = on;
        self.reported.codex_threads = codex;
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;
