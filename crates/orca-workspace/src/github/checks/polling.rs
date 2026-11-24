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
    pub(super) fn clear(&self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{sync::mpsc, thread};

    fn request(intent: Intent) -> Request<'static> {
        Request {
            credential: [0; 32],
            number: 7,
            head: Some("a"),
            intent,
            policy: Policy {
                reuse_seconds: 10,
                ..Policy::default()
            },
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    fn rows(label: &str) -> io::Result<(String, Value, Duration)> {
        Ok(("a".into(), json!([label]), Duration::from_secs(55)))
    }

    #[test]
    fn only_matching_bounded_timers_can_skip_a_provider_read() {
        let polls = Polls::default();
        let timed = || request(Intent::Timed(Cadence::Reduced));
        polls
            .read(request(Intent::Ordinary), || rows("selected"))
            .unwrap();
        assert_eq!(
            polls.read(timed(), || panic!("timer should hit")).unwrap(),
            json!(["selected"])
        );
        for req in [
            Request {
                number: 8,
                ..timed()
            },
            Request {
                credential: [2; 32],
                ..timed()
            },
            Request {
                policy: Policy {
                    generation: 1,
                    ..timed().policy
                },
                ..timed()
            },
            request(Intent::Fresh),
            request(Intent::Ordinary),
            request(Intent::Timed(Cadence::Default)),
        ] {
            assert_eq!(
                polls.read(req, || rows("changed")).unwrap(),
                json!(["changed"])
            );
        }
        let denied = || Err(io::Error::other("fresh head denied"));
        assert!(
            polls
                .read(
                    Request {
                        head: Some("b"),
                        ..timed()
                    },
                    denied
                )
                .is_err()
        );
        assert!(polls.read(timed(), denied).is_err());
        for (label, ttl) in [
            (String::from("no-store"), Duration::ZERO),
            ("x".repeat(128 * 1024), Duration::from_secs(60)),
        ] {
            polls
                .read(timed(), || Ok(("a".into(), json!([label]), ttl)))
                .unwrap();
            assert!(polls.read(timed(), denied).is_err());
        }
        let disabled = Request {
            policy: Policy::default(),
            ..timed()
        };
        polls.read(disabled, || rows("live only")).unwrap();
        assert!(polls.read(timed(), denied).is_err());
    }

    #[test]
    fn delayed_earlier_list_cannot_restore_old_rows_or_a_newer_denial() {
        for newer in ["new", "denied", "different-head"] {
            let polls = Polls::default();
            thread::scope(|scope| {
                let (started, wait_started) = mpsc::channel();
                let (release, wait_release) = mpsc::channel();
                let old = scope.spawn(|| {
                    polls.read(request(Intent::Ordinary), move || {
                        started.send(()).unwrap();
                        wait_release.recv_timeout(Duration::from_secs(5)).unwrap();
                        rows("old")
                    })
                });
                wait_started.recv_timeout(Duration::from_secs(5)).unwrap();
                let result = polls.read(request(Intent::Fresh), || match newer {
                    "new" => rows("new"),
                    "denied" => Err(io::Error::other("access revoked")),
                    _ => Ok(("b".into(), json!(["other head"]), Duration::from_secs(60))),
                });
                release.send(()).unwrap();
                let earlier = old.join().unwrap();
                if newer == "new" {
                    assert_eq!(earlier.unwrap(), result.unwrap());
                } else {
                    assert!(earlier.is_err());
                }
                if newer == "denied" {
                    assert!(
                        polls
                            .read(request(Intent::Timed(Cadence::Off)), || Err(
                                io::Error::other("still denied")
                            ))
                            .is_err()
                    );
                }
            });
        }
    }
}
