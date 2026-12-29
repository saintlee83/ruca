//! The rate limits that GitHub said are used up, until when. What Ruca reads by itself waits for
//! that time, whichever request ran into it.
use reqwest::{Url, header::HeaderMap};
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// GitHub counts by the hour. A wrong clock or an odd answer must not make Ruca wait for longer,
/// nor ask in a loop.
const LONGEST: Duration = Duration::from_secs(60 * 60);
const SHORTEST: Duration = Duration::from_secs(60);

/// Without `Debug`: it holds a token.
struct Limit {
    server: String,
    token: Option<String>,
    until: SystemTime,
}

static LIMITS: Mutex<Vec<Limit>> = Mutex::new(Vec::new());

fn limits() -> MutexGuard<'static, Vec<Limit>> {
    let mut limits = LIMITS.lock().unwrap_or_else(PoisonError::into_inner);
    let left = |limit: &Limit| limit.until.duration_since(SystemTime::now());
    // One further away is from before the clock was set back.
    limits.retain(|limit| left(limit).is_ok_and(|left| !left.is_zero() && left <= LONGEST));
    limits
}

fn server(url: &str) -> String {
    Url::parse(url).map_or_else(|_| String::new(), |url| url.origin().ascii_serialization())
}

/// Remembers the time that a refusal names.
pub(super) fn note(url: &str, token: Option<&str>, headers: &HeaderMap) {
    let text = |name| headers.get(name)?.to_str().ok();
    let number = |name| text(name)?.parse::<u64>().ok();
    // The search has a limit of its own, of a minute.
    if !matches!(
        text("x-ratelimit-resource"),
        None | Some("core" | "graphql")
    ) {
        return;
    }
    let now = SystemTime::now();
    let reset = || {
        let at = number("x-ratelimit-reset").filter(|_| number("x-ratelimit-remaining") == Some(0));
        let at = UNIX_EPOCH.checked_add(Duration::from_secs(at?))?;
        Some(at.duration_since(now).unwrap_or_default())
    };
    let Some(wait) = number("retry-after")
        .map(Duration::from_secs)
        .or_else(reset)
    else {
        return;
    };
    let limit = Limit {
        server: server(url),
        token: token.map(str::to_owned),
        until: now + wait.clamp(SHORTEST, LONGEST),
    };
    let mut limits = limits();
    limits.retain(|old| (&old.server, &old.token) != (&limit.server, &limit.token));
    limits.push(limit);
}

/// Until when GitHub takes no request with this sign-in, as far as it said so.
pub(super) fn running(url: &str, token: Option<&str>) -> Option<SystemTime> {
    let limits = limits();
    let mut limits = limits.iter();
    limits
        .find(|limit| limit.token.as_deref() == token && limit.server == server(url))
        .map(|limit| limit.until)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_holds_for_its_sign_in_until_the_time_that_github_names() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let at = |seconds: u64| (now.as_secs() + seconds).to_string();
        // Each in seconds from now, or none if nothing is to be waited for.
        for (case, headers, wait) in [
            ("none", vec![], None),
            ("after", vec![("retry-after", "600".into())], Some(600)),
            ("short", vec![("retry-after", "0".into())], Some(60)),
            (
                "spent",
                vec![
                    ("x-ratelimit-remaining", "0".into()),
                    ("x-ratelimit-reset", at(1200)),
                    ("x-ratelimit-resource", "graphql".into()),
                ],
                Some(1200),
            ),
            (
                "far",
                vec![
                    ("x-ratelimit-remaining", "0".into()),
                    ("x-ratelimit-reset", at(90_000)),
                ],
                Some(3600),
            ),
            (
                "left",
                vec![
                    ("x-ratelimit-remaining", "7".into()),
                    ("x-ratelimit-reset", at(1200)),
                ],
                None,
            ),
            (
                "search",
                vec![
                    ("x-ratelimit-remaining", "0".into()),
                    ("x-ratelimit-reset", at(1200)),
                    ("x-ratelimit-resource", "search".into()),
                ],
                None,
            ),
        ] {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.insert(name, value.parse().unwrap());
            }
            let base = "https://limits.example.invalid";
            note(&format!("{base}/graphql"), Some(case), &map);
            let until = running(&format!("{base}/repos/acme/app"), Some(case));
            let left = until.map(|at| at.duration_since(UNIX_EPOCH).unwrap() - now);
            let near = |left: Duration| left.as_secs().abs_diff(wait.unwrap()) < 30;
            assert_eq!(left.is_some(), wait.is_some(), "{case}");
            assert!(left.is_none_or(near), "{case}");
        }
        // Not for another sign-in, without one, or on another server.
        assert!(running("https://limits.example.invalid", None).is_none());
        assert!(running("https://limits.example.invalid", Some("other")).is_none());
        assert!(running("https://other.example.invalid", Some("after")).is_none());
        // The clock was set back since.
        limits().push(Limit {
            server: "https://limits.example.invalid".into(),
            token: Some("ahead".into()),
            until: SystemTime::now() + LONGEST * 3,
        });
        assert!(running("https://limits.example.invalid", Some("ahead")).is_none());
    }
}
