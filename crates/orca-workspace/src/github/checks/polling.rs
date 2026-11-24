//! Order overlapping complete observations and optionally serve a bounded, owner-approved timer hit.
use super::refresh::{Cadence, Fingerprint, Intent, Policy};
use serde_json::Value;
use std::{
    collections::{BTreeSet, VecDeque},
    io,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(PartialEq, Eq)]
struct Key {
    token: Fingerprint,
    number: u64,
    generation: u64,
}
#[derive(Default)]
pub(super) struct Polls(Mutex<VecDeque<(Key, Arc<Slot>)>>);
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    ready: Condvar,
}
#[derive(Default)]
struct State {
    sequence: u64,
    active: usize,
    fresh: BTreeSet<u64>,
    last: Option<Read>,
    failed: u64,
}
#[derive(Clone)]
struct Read {
    sequence: u64,
    head: String,
    rows: Arc<Value>,
    until: Instant,
}
pub(super) struct Request<'a> {
    pub credential: Fingerprint,
    pub number: u64,
    pub head: Option<&'a str>,
    pub intent: Intent,
    pub policy: Policy,
    pub deadline: Instant,
}
impl Polls {
    fn slot(&self, key: Key) -> io::Result<Arc<Slot>> {
        let mut slots = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let slot = if let Some(index) = slots.iter().position(|(k, _)| k == &key) {
            slots.remove(index).unwrap().1
        } else {
            if slots.len() >= 32 {
                let idle = slots
                    .iter()
                    .position(|(_, s)| Arc::strong_count(s) == 1)
                    .ok_or_else(|| io::Error::other("GitHub check observations are busy"))?;
                slots.remove(idle);
            }
            Arc::default()
        };
        slots.push_back((key, Arc::clone(&slot)));
        Ok(slot)
    }
    pub fn read(
        &self,
        r: Request<'_>,
        fetch: impl FnOnce() -> io::Result<(String, Value, Duration)>,
    ) -> io::Result<Value> {
        let slot = self.slot(Key {
            token: r.credential,
            number: r.number,
            generation: r.policy.generation,
        })?;
        let start = Instant::now();
        let fresh = matches!(r.intent, Intent::Fresh);
        let timed = matches!(
            r.intent,
            Intent::Timed(Cadence::Reduced | Cadence::Minimal | Cadence::Off)
        );
        let mut state = slot.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(last) = &mut state.last
            && r.head.is_some_and(|h| !h.eq_ignore_ascii_case(&last.head))
        {
            last.until = start;
        }
        if timed
            && r.policy.reuse_seconds != 0
            && state.active == 0
            && let Some(last) = &state.last
            && start < last.until
        {
            return Ok((*last.rows).clone());
        }
        state.sequence += 1;
        let seq = state.sequence;
        state.active += 1;
        if fresh {
            state.fresh.insert(seq);
        }
        drop(state);
        let result = fetch();
        let mut state = slot.state.lock().unwrap_or_else(|p| p.into_inner());
        state.fresh.remove(&seq);
        let result = (|| {
            let (head, rows, cache_for) = match result {
                Ok(observation) => observation,
                Err(error) => {
                    state.failed = state.failed.max(seq);
                    if state.last.as_ref().is_some_and(|s| s.sequence <= seq) {
                        state.last = None;
                    }
                    return Err(error);
                }
            };
            let mut ttl = cache_for.min(Duration::from_secs(u64::from(r.policy.reuse_seconds)));
            if !ttl.is_zero() && rows.to_string().len() > 128 * 1024 {
                ttl = Duration::ZERO;
            }
            let own = Read {
                sequence: seq,
                head,
                rows: Arc::new(rows),
                until: start + ttl,
            };
            if seq >= state.failed && state.last.as_ref().is_none_or(|s| s.sequence < seq) {
                state.last = Some(own.clone());
            }
            Ok(own)
        })();
        slot.ready.notify_all();
        // A manual refresh supersedes a still-running earlier observation. Waits point strictly forward.
        let wait_for_newer =
            |s: &mut State| result.is_ok() && s.fresh.last().is_some_and(|n| *n > seq);
        let (mut state, timeout) = slot
            .ready
            .wait_timeout_while(
                state,
                r.deadline.saturating_duration_since(Instant::now()),
                wait_for_newer,
            )
            .unwrap_or_else(|p| p.into_inner());
        state.active -= 1;
        let answer = result.and_then(|own| {
            if timeout.timed_out() && state.fresh.last().is_some_and(|n| *n > seq) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Timed out waiting for the newer GitHub refresh",
                ));
            }
            if state.failed > seq {
                return Err(io::Error::other(
                    "A newer GitHub check read failed; refresh this pull request",
                ));
            }
            let latest = state
                .last
                .as_ref()
                .filter(|s| s.sequence > seq)
                .unwrap_or(&own);
            if latest.head != own.head {
                return Err(io::Error::other(
                    "GitHub pull request head changed during overlapping reads",
                ));
            }
            Ok((*latest.rows).clone())
        });
        if state.active == 0
            && state
                .last
                .as_ref()
                .is_some_and(|s| Instant::now() >= s.until)
        {
            state.last = None;
        }
        answer
    }
}
