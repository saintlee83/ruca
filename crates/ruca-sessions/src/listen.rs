//! What the agent of a terminal session says, for a window that shows no tab of it: the title it
//! gives its window, and that it works, asks or is done. It only reads.
use crate::{
    Session,
    agent_report::{self, OPENCODE, Reports, State, TERMINAL_AGENT},
    now, resources,
};
use ruca_terminal::{Callbacks, Parser, Screen, agents::agent_id};
use std::{
    ffi::OsStr,
    io,
    num::NonZeroU16,
    time::{Duration, Instant},
};

/// What is said in the output itself.
#[derive(Default)]
struct Heard {
    title: String,
    said: Option<State>,
    /// Something was said since the last look.
    again: bool,
}

impl Callbacks for Heard {
    fn set_window_title(&mut self, _: &mut Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title).trim().to_owned();
    }

    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        if let [b"7501", body] = params
            && let Some(state) = agent_report::from_terminal(body)
        {
            self.said = state;
            self.again = true;
        }
    }
}

/// The last word of an agent that still runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word {
    pub state: State,
    pub at_ms: u64,
    /// It came since the session was looked at first, and with this look.
    pub news: bool,
    /// The agent does not tell of every interruption: that it works holds only while it prints.
    pub lapses: bool,
}

pub struct Listener {
    reports: Reports,
    output: Parser<Heard>,
    through: u64,
    /// The process of a [`TERMINAL_AGENT`] that was started by hand in a shell.
    by_hand: Option<(u32, u64)>,
    known: bool,
    said_ms: u64,
    /// The agent the session was started with, or that runs in it.
    pub agent: Option<&'static str>,
    pub word: Option<Word>,
    /// When it last printed something.
    pub printed: Option<Instant>,
}

impl Default for Listener {
    fn default() -> Self {
        let (rows, cols) = (NonZeroU16::new(24).unwrap(), NonZeroU16::new(80).unwrap());
        Self {
            reports: Reports::default(),
            output: Parser::new_with_callbacks(rows, cols, 0, Heard::default()),
            through: 0,
            by_hand: None,
            known: false,
            said_ms: 0,
            agent: None,
            word: None,
            printed: None,
        }
    }
}

impl Listener {
    /// Reads what is new. `program` is what the session runs. Without `hooks` the reports of the
    /// agents' hooks count for nothing, as the setting says.
    pub fn listen(&mut self, session: &Session, program: &str, hooks: bool) -> io::Result<()> {
        let quiet = session.quiet_for()?;
        let (first, bytes) = session.output_between(self.through, i64::MAX as u64)?;
        self.through = first + bytes.len() as u64;
        self.output.process(&bytes);
        self.printed = quiet.and_then(|quiet| Instant::now().checked_sub(quiet));
        let started = agent_id(OsStr::new(program));
        let heard = self.output.callbacks_mut();
        let again = std::mem::take(&mut heard.again);
        // Any program can print it, so it counts only where that agent runs.
        if heard.said.is_some() && started.is_none() {
            let runs = |(pid, born)| resources::birth(pid) == Some(born);
            if !self.by_hand.is_some_and(runs) {
                let found = resources::find_programs(session, TERMINAL_AGENT);
                self.by_hand = found.first().copied();
            }
        } else {
            self.by_hand = None;
        }
        if started != Some(TERMINAL_AGENT) && self.by_hand.is_none() {
            heard.said = None;
        }
        if again {
            // At the first look only its last output has a time.
            let ago = quiet.filter(|_| !self.known).unwrap_or(Duration::ZERO);
            self.said_ms = now().saturating_sub(ago.as_millis() as u64);
        }
        let news = self.reports.poll(session);
        let report = self.reports.current().filter(|_| hooks);
        self.agent = started
            .or(self.by_hand.map(|_| TERMINAL_AGENT))
            .or(report.as_ref().map(|report| report.agent));
        self.word = match (heard.said, report) {
            (Some(state), _) => Some(Word {
                state,
                at_ms: self.said_ms,
                news: again && self.known,
                lapses: false,
            }),
            (None, report) => report.map(|report| Word {
                state: report.state,
                at_ms: now().saturating_sub(self.reports.age().as_millis() as u64),
                news: news == Some(true) && self.known,
                lapses: report.agent != OPENCODE,
            }),
        };
        self.known = true;
        Ok(())
    }

    /// The title its program last gave the window.
    pub fn title(&self) -> &str {
        &self.output.callbacks().title
    }
}

#[cfg(test)]
mod tests;
