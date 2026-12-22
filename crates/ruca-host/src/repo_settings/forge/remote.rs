//! Classify a direct fetch URL without contacting the forge or expanding an
//! SSH alias. No transport username, password or query string is returned.
use super::{AMBIGUOUS, Fault};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

#[derive(Default, PartialEq)]
enum Remote {
    #[default]
    Local,
    GitHub(String),
    Other(&'static str),
    Unknown,
}

#[derive(PartialEq)]
pub(super) struct Sources {
    origin: Remote,
    upstream: Remote,
}

fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && !value.starts_with(['.', '-'])
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn organization(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 50
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn azure(host: &str, path: &str, ssh: bool) -> bool {
    // Cloud projects and repository names commonly contain URL-encoded spaces.
    let parts = path.split('/').collect::<Vec<_>>();
    if parts
        .iter()
        .any(|v| v.starts_with("%20") || v.ends_with("%20") || !component(&v.replace("%20", "-")))
    {
        return false;
    }
    if ssh {
        return matches!(host, "ssh.dev.azure.com" | "vs-ssh.visualstudio.com")
            && matches!(parts.as_slice(), [v, org, _, _] if v.eq_ignore_ascii_case("v3") && organization(org));
    }
    let tail = if host == "dev.azure.com" {
        if !organization(parts[0]) {
            return false;
        }
        &parts[1..]
    } else if host
        .strip_suffix(".visualstudio.com")
        .is_some_and(organization)
    {
        if parts[0].eq_ignore_ascii_case("defaultcollection") {
            &parts[1..]
        } else {
            parts.as_slice()
        }
    } else {
        return false;
    };
    matches!(tail, [marker, _] | [_, marker, _] if marker.eq_ignore_ascii_case("_git"))
}

fn network(raw: &str) -> Option<Remote> {
    if raw.is_empty()
        || raw.len() > 8192
        || raw.contains(['?', '#', '\\'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let (host, path, ssh) = if let Some((scheme, rest)) = raw.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let ssh = matches!(scheme.as_str(), "ssh" | "git+ssh");
        if !ssh && !matches!(scheme.as_str(), "http" | "https" | "git") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let server = authority.rsplit('@').next()?;
        if authority.matches('@').count() > 1
            || server.is_empty()
            || server.ends_with(':')
            || !server
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b':'))
        {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        if url.port() == Some(0) || (!ssh && url.port().is_some()) {
            return None;
        }
        (url.host_str()?.to_ascii_lowercase(), path, ssh)
    } else {
        let (authority, path) = raw.split_once(':')?;
        let (user, host) = authority.split_once('@')?;
        if user.is_empty() || user.contains('/') || host.contains('@') {
            return None;
        }
        (host.to_ascii_lowercase(), path, true)
    };
    // Inspect the literal path so URL normalization cannot hide dot segments.
    let path = path.trim_end_matches('/');
    let path = match path.get(path.len().saturating_sub(4)..) {
        Some(suffix) if suffix.eq_ignore_ascii_case(".git") => &path[..path.len() - 4],
        _ => path,
    };
    if azure(&host, path, ssh) {
        return Some(Remote::Other("azure-devops"));
    }
    if !path.split('/').all(component) {
        return None;
    }
    let count = path.split('/').count();
    if count >= 2 && (host == "gitlab.com" || ssh && host == "altssh.gitlab.com") {
        return Some(Remote::Other("gitlab"));
    }
    if count != 2 {
        return None;
    }
    if host == "github.com" || ssh && host == "ssh.github.com" {
        // Reuse the checkout binding validator on the public authority and
        // literal path only. Credentials never reach the returned identity.
        let slug = ruca_workspace::github::binding_repository(
            "github.com",
            &format!("https://github.com/{path}.git"),
        )
        .ok()?;
        return Some(Remote::GitHub(slug));
    }
    if host == "bitbucket.org"
        || ssh && matches!(host.as_str(), "ssh.bitbucket.org" | "altssh.bitbucket.org")
    {
        return Some(Remote::Other("bitbucket"));
    }
    (host == "codeberg.org").then_some(Remote::Other("gitea"))
}

impl Remote {
    fn parse(raw: &str) -> Self {
        if !raw.is_empty()
            && (!raw.contains(':')
                || raw.starts_with("file://")
                || raw.as_bytes().get(1) == Some(&b':')
                    && raw
                        .as_bytes()
                        .get(2)
                        .is_some_and(|&c| matches!(c, b'/' | b'\\')))
        {
            return Self::Local;
        }
        network(raw).unwrap_or(Self::Unknown)
    }
    fn github(&self) -> Value {
        let Self::GitHub(slug) = self else {
            return Value::Null;
        };
        let Some((owner, repo)) = slug.split_once('/') else {
            return Value::Null;
        };
        json!({"owner":owner,"repo":repo,"host":"github.com"})
    }
}

impl Sources {
    pub(super) fn read(mut remotes: BTreeMap<String, String>) -> Result<Self, Fault> {
        let mut get = |name: &str| {
            remotes
                .remove(name)
                .map(|v| Remote::parse(&v))
                .unwrap_or_default()
        };
        let upstream = get("upstream");
        let mut origin = get("origin");
        if matches!(origin, Remote::Local) {
            // Only GitHub uses a stand-in for a missing/local origin. More
            // than one possible network remote needs an explicit selection.
            let mut alternatives = remotes
                .values()
                .map(|v| Remote::parse(v))
                .filter(|v| !matches!(v, Remote::Local));
            if let Some(candidate) = alternatives.next() {
                if alternatives.next().is_some() {
                    return Err(AMBIGUOUS);
                }
                if matches!(candidate, Remote::GitHub(_)) {
                    origin = candidate
                }
            }
        }
        Ok(Self { origin, upstream })
    }
    pub(super) fn provider(&self) -> Value {
        match &self.origin {
            Remote::GitHub(_) => "github",
            Remote::Other(id) => *id,
            _ => "unsupported",
        }
        .into()
    }
    pub(super) fn issues(&self, preference: &str) -> Value {
        if preference == "origin" {
            return self.origin.github();
        }
        match &self.upstream {
            Remote::GitHub(_) => self.upstream.github(),
            // A custom server might be GHES, and resolving a local SSH
            // alias would require the owner's personal configuration.
            Remote::Unknown => Value::Null,
            Remote::Local | Remote::Other(_) => self.origin.github(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources<const N: usize>(remotes: [(&str, &str); N]) -> Result<Sources, Fault> {
        Sources::read(
            remotes
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    #[test]
    fn public_hosts_use_their_own_clone_paths_and_canonical_ssh_endpoints() {
        for (url, provider) in [
            ("https://GH-User@GitHub.COM/Org/R.git", "github"),
            ("ssh://git@ssh.github.com:443/Org/R.git", "github"),
            ("git@gitlab.com:Group/Nested/App.git", "gitlab"),
            ("ssh://git@altssh.gitlab.com:443/a/r", "gitlab"),
            ("ssh://git@altssh.bitbucket.org:443/t/p", "bitbucket"),
            ("git@bitbucket.org:team/name.git", "bitbucket"),
            ("https://codeberg.org/a/r.git", "gitea"),
            ("git@ssh.dev.azure.com:v3/T/P/R", "azure-devops"),
            ("https://dev.azure.com/T/App%20V2/_git/R", "azure-devops"),
            ("https://dev.azure.com/T/_git/R", "azure-devops"),
            (
                "https://team.visualstudio.com/DefaultCollection/P/_git/R",
                "azure-devops",
            ),
        ] {
            let s = sources([("origin", url)]).unwrap();
            assert_eq!(s.provider(), provider, "{url}");
            assert_eq!(s.issues("auto").is_null(), provider != "github");
        }
        let s = sources([("origin", "git@github.com:Owner/name.git.git")]).unwrap();
        assert_eq!(
            s.issues("origin"),
            json!({"owner":"Owner","repo":"name.git","host":"github.com"})
        );
    }

    #[test]
    fn unverifiable_authorities_transports_and_paths_do_not_become_public_repositories() {
        for url in [
            "https://github.com@other.invalid/org/name",
            "https://user@other@github.com/org/name",
            "https://github.com.invalid/org/name",
            "https://github.com:123/org/name",
            "https://github.com/org/name?token=sample",
            "https://github.com/org/../another/name",
            "https://github.com/org%2fname/repo",
            "https://github.com/org/name/other",
            "https://bitbucket.org/team/project/repo",
            "https://dev.azure.com/team/project",
            "git@work-alias:team/repo.git",
            "mirror::https://github.com/Org/Repo",
            "file:///fixture/github.com/Org/Repo",
            "C:\\fixture\\github.com\\Org\\Repo",
        ] {
            let s = sources([("origin", url)]).unwrap();
            assert_eq!(s.provider(), "unsupported", "{url}");
            assert!(s.issues("auto").is_null());
        }
    }

    #[test]
    fn issue_routing_and_standins_respect_remote_roles_and_unverified_hosts() {
        let github = "https://github.com/org/repo.git";
        let other = "https://codeberg.org/other/repo";
        let upstream = sources([("upstream", github)]).unwrap();
        assert_eq!(upstream.provider(), "unsupported");
        assert!(upstream.issues("origin").is_null());
        assert_eq!(upstream.issues("auto")["owner"], "org");
        let s = sources([("origin", github), ("upstream", other)]).unwrap();
        assert_eq!(s.issues("upstream")["repo"], "repo");
        let s = sources([("origin", github), ("upstream", "git@corp-alias:o/r")]).unwrap();
        assert!(s.issues("auto").is_null());
        assert_eq!(s.issues("origin")["owner"], "org");
        let s = sources([("origin", "../local"), ("fork", github)]).unwrap();
        assert_eq!(s.provider(), "github");
        let s = sources([("origin", other), ("fork", github)]).unwrap();
        assert_eq!(s.provider(), "gitea");
        assert!(s.issues("auto").is_null());
        assert_eq!(
            sources([("a", github), ("b", other)]).err(),
            Some(AMBIGUOUS)
        );
    }
}
