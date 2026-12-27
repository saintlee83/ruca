//! A long turn. Each step keeps where it stands among the turn's words, as a message that went into
//! the turn does, and the newest steps stay whole: what fills the turn is given up from its start.
use super::{COMPACTED, COMPACTING, COMPACTION_FAILED, LIMIT, LINE, Step, WHOLE};
use crate::chat::outputs::Output;

/// So many steps stay with all that is known of them. Beyond them the oldest calls and thoughts
/// that went well keep only their place.
const KEPT: usize = 2000;

impl Step {
    /// How many bytes of the turn's answer came before it. None in a turn of an earlier Ruca, but
    /// for the messages that went into it.
    pub fn after(&self) -> Option<usize> {
        self.steer.as_ref().map(|steer| steer.after).or(self.after)
    }

    /// Whether nothing of it was kept but its place.
    pub fn given_up(&self) -> bool {
        self.action.is_empty()
    }

    /// Whether it puts a question or a plan to the user.
    pub fn asks(&self) -> bool {
        ["AskUserQuestion", "ExitPlanMode"].contains(&&*self.action)
    }

    pub fn compacts(&self) -> bool {
        [COMPACTING, COMPACTED, COMPACTION_FAILED].contains(&&*self.action)
    }

    /// Whether it was seen to begin and not to end.
    pub fn open(&self) -> bool {
        self.started_ms.is_some() && self.ended_ms.is_none() && !self.failed
    }
}

/// Whether it is known where the turn's steps stand among its words.
pub fn placed(steps: &[Step]) -> bool {
    steps.iter().any(|step| step.after.is_some())
}

/// Whether the turn did more than was kept. An earlier Ruca kept its first 200 steps.
pub fn cut_off(steps: &[Step]) -> bool {
    steps.len() >= if placed(steps) { LIMIT } else { 200 }
}

/// Puts the new steps behind the first `said` bytes of the turn's answer.
pub(in crate::chat) fn place(steps: &mut [Step], said: usize) {
    for step in steps.iter_mut().filter(|step| step.steer.is_none()) {
        step.after.get_or_insert(said);
    }
}

/// One event can hold words and the calls that come after them. Puts the calls among `new` behind
/// both, and tells whether there are any.
pub(in crate::chat) fn behind(new: &mut [Step], said: usize) -> bool {
    let calls = new
        .iter_mut()
        .filter(|step| step.action != crate::chat::timing::THOUGHT && step.steer.is_none());
    calls.map(|step| step.after = Some(said)).count() > 0
}

/// OpenCode has a new part of the answer, on a line of its own, or wrote one anew: the places after
/// that move with what follows it. Tells whether any did.
pub(in crate::chat) fn moved(steps: &mut [Step], was: &str, now: &str) -> bool {
    let more = now.strip_prefix(was);
    if more.is_some_and(|more| was.is_empty() || more.is_empty() || more.starts_with('\n')) {
        return false;
    }
    let alike =
        |pairs: &mut dyn Iterator<Item = (u8, u8)>| pairs.take_while(|(a, b)| a == b).count();
    let start = alike(&mut was.bytes().zip(now.bytes()));
    let end = alike(&mut was.bytes().rev().zip(now.bytes().rev()));
    let end = end.min(was.len().min(now.len()) - start);
    let mut changed = false;
    for step in steps {
        let place = match (&mut step.steer, &mut step.after) {
            (Some(steer), _) => &mut steer.after,
            (_, Some(after)) => after,
            _ => continue,
        };
        // Inside of what changed, it goes to the end of that.
        let left = was.len().saturating_sub(*place);
        if left <= end || *place > start {
            let to = now.len() - left.min(end);
            changed |= std::mem::replace(place, to) != to;
        }
    }
    changed
}

/// Bounds what is written again with each event, and read with each look at the chat.
pub(in crate::chat) fn bound(steps: &mut [Step]) {
    give_up(steps, KEPT);
    super::bound(steps);
    shorten(steps, &mut { WHOLE });
}

fn give_up(steps: &mut [Step], kept: usize) {
    let kept_now = steps.iter().filter(|step| !step.given_up()).count();
    let went_well = |step: &&mut Step| {
        let told = step.failed || step.asks() || step.compacts();
        let told = told || step.steer.is_some() || step.notice.is_some();
        let shown = step.image.is_some() || !step.returned.is_empty() || step.withheld.is_some();
        let more = !step.pulls.is_empty()
            || step.edit.is_some()
            || step.agent.is_some()
            || step.background.is_some();
        !(told || shown || more || step.open() || step.given_up())
    };
    let oldest = steps.iter_mut().filter(went_well);
    for step in oldest.take(kept_now.saturating_sub(kept)) {
        *step = Step {
            after: step.after,
            ..Step::default()
        };
    }
}

/// Leaves the older outputs and thoughts one line once the newer ones fill the room. An output is
/// still read whole when it is opened.
fn shorten(steps: &mut [Step], room: &mut usize) {
    for step in steps.iter_mut().rev() {
        if let Some(agent) = &mut step.agent {
            shorten(&mut agent.steps, room);
        }
        let output = step.output.is_some();
        let Some(said) = step.output.as_mut().or(step.detail.as_mut()) else {
            continue;
        };
        if said.len() > *room
            && let Some((end, _)) = said.char_indices().nth(LINE)
            && &said[end..] != "…"
        {
            let start = format!("{}…", &said[..end]);
            let all = std::mem::replace(said, start);
            if output && !step.whole && step.all.is_none() {
                step.all = Some(Output::of(&all));
            }
        }
        *room = room.saturating_sub(said.len());
    }
}

#[cfg(test)]
mod tests;
