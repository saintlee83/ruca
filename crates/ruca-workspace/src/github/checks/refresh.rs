//! In-memory HTTP validators for one approved project and grant. A completed entry always requires
//! an authenticated provider response before its contents can be returned to another request.
use reqwest::header::HeaderValue;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

pub type Fingerprint = [u8; 32];
pub(super) fn fingerprint(token: Option<&str>, base: &str, blob: Option<&str>) -> Fingerprint {
    let mut hash = Sha256::new();
    for s in [base, blob.unwrap_or(""), token.unwrap_or("")] {
        hash.update((s.len() as u64).to_be_bytes());
        hash.update(s);
    }
    hash.finalize().into()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cadence {
    #[default]
    Default,
    Reduced,
    Minimal,
    Off,
}
impl std::str::FromStr for Cadence {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "default" => Ok(Self::Default),
            "reduced" => Ok(Self::Reduced),
            "minimal" => Ok(Self::Minimal),
            "off" => Ok(Self::Off),
            _ => Err("Expected default, reduced, minimal or off".into()),
        }
    }
}
/// Owner-selected timer policy. Zero seconds keeps every paired observation live-verified.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Policy {
    pub cadence: Option<Cadence>,
    pub reuse_seconds: u8,
    pub(crate) generation: u64,
}
impl crate::Store {
    pub fn github_check_policy(&self) -> io::Result<Policy> {
        let p = self.catalog()?.github_check_policy.unwrap_or_default();
        if p.reuse_seconds > 60 {
            return Err(crate::invalid(
                "GitHub check reuse is limited to 60 seconds",
            ));
        }
        Ok(p)
    }
    /// `None` leaves a part as it is. `Some(None)` returns the cadence to the host's own setting.
    pub fn set_github_check_policy(
        &self,
        cadence: Option<Option<Cadence>>,
        reuse: Option<u8>,
    ) -> io::Result<Policy> {
        if reuse.is_some_and(|s| s > 60) {
            return Err(crate::invalid(
                "GitHub check reuse is limited to 60 seconds",
            ));
        }
        self.change_catalog(|c| {
            let p = c.github_check_policy.get_or_insert_with(Policy::default);
            if let Some(cadence) = cadence {
                p.cadence = cadence;
            }
            if let Some(seconds) = reuse {
                p.reuse_seconds = seconds;
            }
            Ok(())
        })?;
        self.github_check_policy()
    }
    /// A locally submitted GitHub write can change checks before the provider replies.
    pub(crate) fn invalidate_github_checks(&self) -> io::Result<()> {
        if self.github_check_policy()?.reuse_seconds > 0 {
            self.change_catalog(|_| Ok(()))?;
        }
        Ok(())
    }
}
#[derive(Clone, Copy)]
pub enum Intent {
    Ordinary,
    Fresh,
    Timed(Cadence),
    CompletedLog,
    LogAuthorization,
}
impl Intent {
    fn accepts(self, age: Duration) -> bool {
        match self {
            Self::CompletedLog | Self::LogAuthorization | Self::Timed(Cadence::Off) => true,
            Self::Timed(Cadence::Reduced) => age < Duration::from_secs(300),
            Self::Timed(Cadence::Minimal) => age < Duration::from_secs(600),
            _ => false,
        }
    }
}
pub(super) enum Response {
    Unchanged,
    ForgetAfterUse,
    Body(Vec<u8>, Option<HeaderValue>),
}
type Bytes = Arc<[u8]>;
type Shared = Result<(Bytes, Option<HeaderValue>), (io::ErrorKind, String)>;
struct Flight {
    deadline: Instant,
    result: Mutex<Option<Shared>>,
    ready: Condvar,
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    credential: Fingerprint,
    resource: String,
}
struct Saved {
    key: Key,
    etag: HeaderValue,
    data: Bytes,
    started: Instant,
    sequence: u64,
}
#[derive(Default)]
struct State {
    entries: VecDeque<Saved>,
    flights: HashMap<(Key, bool), Arc<Flight>>,
    sequence: u64,
    bytes: usize,
}
/// Owned by a single host grant. No token, signed URL or response is serialized to disk.
#[derive(Default)]
pub struct Cache {
    pub(super) polls: super::polling::Polls,
    state: Mutex<State>,
}
impl Cache {
    /// Detach all bounded lists when this grant observes its pinned binding change.
    pub fn forget_lists(&self) {
        self.polls.clear();
    }

    pub(super) fn read(
        &self,
        credential: Fingerprint,
        resource: String,
        intent: Intent,
        deadline: Instant,
        fetch: impl FnOnce(Option<&HeaderValue>) -> io::Result<Response>,
    ) -> io::Result<Bytes> {
        let key = Key {
            credential,
            resource,
        };
        let now = Instant::now();
        // Different conditional and ordinary intents do not share a network request.
        let flight_key = (
            key.clone(),
            matches!(intent, Intent::Timed(_) | Intent::CompletedLog),
        );
        let fresh = matches!(intent, Intent::Fresh | Intent::LogAuthorization);
        let (wait_for, flight, mut old, sequence) = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let old = state
                .entries
                .iter()
                .find(|e| e.key == key && intent.accepts(now.saturating_duration_since(e.started)))
                .map(|e| (e.etag.clone(), e.data.clone()));
            let wait_for = (!fresh)
                .then(|| {
                    state
                        .flights
                        .get(&flight_key)
                        .filter(|f| f.deadline > now)
                        .cloned()
                })
                .flatten();
            let flight = if fresh || wait_for.is_some() {
                None
            } else {
                let f = Arc::new(Flight {
                    deadline,
                    result: Default::default(),
                    ready: Default::default(),
                });
                state.flights.insert(flight_key.clone(), f.clone());
                Some(f)
            };
            state.sequence += 1;
            (wait_for, flight, old, state.sequence)
        };
        if let Some(running) = wait_for {
            let wait = deadline.saturating_duration_since(Instant::now());
            let (answer, _) = running
                .ready
                .wait_timeout_while(
                    running.result.lock().unwrap_or_else(|p| p.into_inner()),
                    wait,
                    |v| v.is_none(),
                )
                .unwrap_or_else(|p| p.into_inner());
            // A concurrent token can lose access to checks, Actions or blob storage while another
            // request holds a response. Revalidate that exact representation for this caller.
            let (bytes, tag) = answer
                .as_ref()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "Timed out waiting for GitHub read")
                })?
                .clone()
                .map_err(|(kind, message)| io::Error::new(kind, message))?;
            old = tag.map(|t| (t, bytes));
        }
        let result = fetch(old.as_ref().map(|(tag, _)| tag)).and_then(|reply| match reply {
            Response::Unchanged | Response::ForgetAfterUse => old
                .as_ref()
                .map(|(tag, b)| {
                    if matches!(reply, Response::Unchanged) {
                        (b.clone(), Some(tag.clone()), true)
                    } else {
                        (b.clone(), None, false)
                    }
                })
                .ok_or_else(|| {
                    crate::invalid("Unexpected GitHub 304 without an authenticated validator")
                }),
            Response::Body(bytes, tag) => Ok((Arc::<[u8]>::from(bytes), tag, false)),
        });
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let existing = state.entries.iter().position(|e| e.key == key);
        if existing.is_none_or(|index| state.entries[index].sequence <= sequence)
            && !matches!(&result, Ok((_, _, true)))
        {
            if let Some(index) = existing {
                state.bytes -= state.entries.remove(index).unwrap().data.len();
            }
            if let Ok((body, Some(tag), _)) = &result
                && body.len() <= 1024 * 1024
            {
                while state.entries.len() >= 128 || state.bytes + body.len() > 1024 * 1024 {
                    if let Some(e) = state.entries.pop_front() {
                        state.bytes -= e.data.len()
                    } else {
                        break;
                    }
                }
                state.entries.push_back(Saved {
                    key,
                    etag: tag.clone(),
                    data: body.clone(),
                    started: now,
                    sequence,
                });
                state.bytes += body.len();
            }
        }
        let result = result.map(|(body, tag, _)| (body, tag));
        if let Some(f) = flight {
            if state
                .flights
                .get(&flight_key)
                .is_some_and(|current| Arc::ptr_eq(current, &f))
            {
                state.flights.remove(&flight_key);
            }
            *f.result.lock().unwrap_or_else(|p| p.into_inner()) = Some(
                result
                    .as_ref()
                    .cloned()
                    .map_err(|e| (e.kind(), e.to_string())),
            );
            f.ready.notify_all();
        }
        result.map(|(body, _)| body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};
    fn tag() -> HeaderValue {
        HeaderValue::from_static("\"abc\"")
    }
    fn body() -> io::Result<Response> {
        Ok(Response::Body(b"approved".to_vec(), Some(tag())))
    }
    #[test]
    fn only_current_validators_release_bytes_and_auth_failure_removes_cached_data() {
        let cache = Cache::default();
        let until = Instant::now() + Duration::from_secs(2);
        let read = |key: &str, token, intent, expected: bool, result: io::Result<Response>| {
            cache.read(
                fingerprint(token, "test", None),
                key.into(),
                intent,
                until,
                |v| {
                    assert_eq!(v.is_some(), expected);
                    result
                },
            )
        };
        read("1:head:job", Some("one"), Intent::Ordinary, false, body()).unwrap();
        assert_eq!(
            &*read(
                "1:head:job",
                Some("one"),
                Intent::Timed(Cadence::Reduced),
                true,
                Ok(Response::Unchanged)
            )
            .unwrap(),
            b"approved"
        );
        read(
            "1:head:job",
            Some("two"),
            Intent::Timed(Cadence::Off),
            false,
            Ok(Response::Unchanged),
        )
        .unwrap_err();
        read(
            "1:shifted:job",
            Some("one"),
            Intent::Timed(Cadence::Off),
            false,
            Ok(Response::Unchanged),
        )
        .unwrap_err();
        read("1:head:job", Some("one"), Intent::Fresh, false, body()).unwrap();
        read(
            "1:head:job",
            Some("one"),
            Intent::Timed(Cadence::Off),
            true,
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "changed")),
        )
        .unwrap_err();
        read(
            "1:head:job",
            Some("one"),
            Intent::Timed(Cadence::Off),
            false,
            Ok(Response::Unchanged),
        )
        .unwrap_err();
        for (mode, seconds) in [(Cadence::Reduced, 300), (Cadence::Minimal, 600)] {
            assert!(Intent::Timed(mode).accepts(Duration::from_secs(seconds - 1)));
            assert!(!Intent::Timed(mode).accepts(Duration::from_secs(seconds)));
        }
        assert!(!Intent::Timed(Cadence::Default).accepts(Duration::ZERO));
    }
    #[test]
    fn joining_shares_a_body_only_after_separate_authorization_and_user_refresh_does_not_wait() {
        let cache = Arc::new(Cache::default());
        let (began, observed) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(5);
        let tok = fingerprint(Some("one"), "test", None);
        thread::scope(|s| {
            let c = cache.clone();
            let producer = s.spawn(move || {
                c.read(tok, "same".into(), Intent::Ordinary, deadline, |old| {
                    assert!(old.is_none());
                    began.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(4)).unwrap();
                    body()
                })
            });
            observed.recv_timeout(Duration::from_secs(2)).unwrap();
            let c = cache.clone();
            let joiner = s.spawn(move || {
                c.read(tok, "same".into(), Intent::Ordinary, deadline, |old| {
                    assert_eq!(old, Some(&tag()));
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "now revoked",
                    ))
                })
            });
            while !cache
                .state
                .lock()
                .unwrap()
                .flights
                .values()
                .any(|f| Arc::strong_count(f) > 2)
            {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            cache
                .read(tok, "same".into(), Intent::Fresh, deadline, |old| {
                    assert!(old.is_none());
                    Ok(Response::Body(
                        b"latest".to_vec(),
                        Some(HeaderValue::from_static("\"new\"")),
                    ))
                })
                .unwrap();
            release.send(()).unwrap();
            assert_eq!(&*producer.join().unwrap().unwrap(), b"approved");
            assert_eq!(
                joiner.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            let data = cache
                .read(
                    tok,
                    "same".into(),
                    Intent::Timed(Cadence::Off),
                    deadline,
                    |old| {
                        assert_eq!(old.unwrap(), "\"new\"");
                        Ok(Response::Unchanged)
                    },
                )
                .unwrap();
            assert_eq!(&*data, b"latest");
        });
    }
}
