//! Build provider links using local refs and configured URLs, without contacting a forge.
use super::{
    check_oid, checkout,
    remote::{branch, lines, safe_name},
};
use crate::invalid;
use std::{collections::BTreeSet, io, path::Path};

fn repo_parts(s: &str) -> bool {
    s.len() <= 1024
        && s.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.len() <= 255
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}
pub(super) fn github_slug(project: &str) -> Option<&str> {
    (project.split('/').count() == 2 && repo_parts(project)).then_some(project)
}
pub(super) fn parse(input: &str) -> Option<(&'static str, String)> {
    let input = input.strip_prefix("git+").unwrap_or(input);
    if input.chars().any(char::is_control) {
        return None;
    }
    let (hostname, slug) = if input.contains("://") {
        let url = reqwest::Url::parse(input).ok()?;
        if !matches!(url.scheme(), "https" | "http" | "ssh" | "ssh+git" | "git")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        (
            url.host_str()?.to_owned(),
            url.path().trim_start_matches('/').to_owned(),
        )
    } else {
        let (server, slug) = input.split_once(':')?;
        let host = match server.to_ascii_lowercase().as_str() {
            "gitlab" => "gitlab.com",
            "bitbucket" => "bitbucket.org",
            _ => server.rsplit('@').next()?,
        };
        (host.to_lowercase(), slug.to_owned())
    };
    let host = match hostname.to_ascii_lowercase().as_str() {
        "gitlab.com" | "altssh.gitlab.com" => "gitlab.com",
        "bitbucket.org" | "ssh.bitbucket.org" => "bitbucket.org",
        _ => return Some(("github.com", crate::github::repository_name(input)?)),
    };
    let slug = slug.trim_matches('/');
    let suffix_at = slug.len().saturating_sub(4);
    let slug = if slug
        .get(suffix_at..)
        .is_some_and(|s| s.eq_ignore_ascii_case(".git"))
    {
        &slug[..suffix_at]
    } else {
        slug
    };
    let mut decoded = Vec::new();
    for segment in slug.split('/') {
        let segment = percent_encoding::percent_decode_str(segment)
            .decode_utf8()
            .ok()?;
        if segment.contains('/') {
            return None;
        }
        decoded.push(segment);
    }
    let slug = decoded.join("/");
    if !repo_parts(&slug)
        || !slug.contains('/')
        || host != "gitlab.com" && github_slug(&slug).is_none()
    {
        return None;
    }
    Some((host, slug))
}

fn encode(component: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in component.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'~' | b'!' | b'\'' | b'(' | b')' | b'*'
            )
        {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

pub fn commit_url(path: &Path, sha: &str) -> io::Result<Option<String>> {
    checkout(path)?;
    let origin = lines(path, &["remote", "get-url", "origin"]).ok();
    format_commit_url(origin.as_deref(), sha)
}

/// Make a source link using an origin already checked by the caller.
pub fn format_commit_url(origin: Option<&str>, sha: &str) -> io::Result<Option<String>> {
    check_oid(sha)?;
    Ok(origin
        .and_then(parse)
        .map(|(host, slug)| commit_page(host, &slug, sha)))
}

fn commit_page(host: &str, slug: &str, sha: &str) -> String {
    let route = match host {
        "gitlab.com" => "-/commit",
        "bitbucket.org" => "commits",
        _ => "commit",
    };
    format!("https://{host}/{slug}/{route}/{sha}")
}

/// The page of a commit on the forge of a remote that has it, as far as the fetched branches
/// tell. The remote of the checked-out branch comes first and then `origin`, so a fork's own
/// commit opens in the fork, and one that only its upstream has opens there.
pub fn published_commit_url(path: &Path, sha: &str) -> io::Result<String> {
    check_oid(sha)?;
    checkout(path)?;
    match file_target(path, Some(sha.to_owned()))? {
        Some((remote, found)) if found == sha => Ok(commit_page(remote.host, &remote.slug, sha)),
        _ => Err(invalid(
            "No branch fetched from GitHub, GitLab or Bitbucket has this commit. Push it, or fetch first.",
        )),
    }
}

pub struct Remote {
    pub name: String,
    host: &'static str,
    slug: String,
    specs: Vec<String>,
}

impl Remote {
    /// Keep unrecognized fetch URLs in refspec ambiguity checks without constructing a link.
    pub fn new(name: String, url: &str, specs: Vec<String>) -> Self {
        let (host, slug) = parse(url).unwrap_or(("", String::new()));
        Self {
            name,
            host,
            slug,
            specs,
        }
    }
}

fn capture<'a>(pattern: &str, value: &'a str) -> Option<&'a str> {
    if let Some((a, b)) = pattern.split_once('*') {
        if b.contains('*') {
            return None;
        }
        value.strip_prefix(a)?.strip_suffix(b)
    } else {
        (pattern == value).then_some("")
    }
}
/// Resolve a local ref through exactly one non-excluded fetch mapping.
pub fn source<'a>(remotes: &'a [Remote], target: &str) -> Option<(&'a Remote, String)> {
    let mut owner = None;
    for r in remotes {
        let mut branches = BTreeSet::new();
        for mapping in &r.specs {
            let Some((src, dst)) = mapping.trim_start_matches('+').split_once(':') else {
                continue;
            };
            let Some(src) = src.strip_prefix("refs/heads/") else {
                continue;
            };
            if src.matches('*').count() != dst.matches('*').count() {
                continue;
            }
            let Some(star) = capture(dst, target) else {
                continue;
            };
            let branch = src.replace('*', star);
            let full = format!("refs/heads/{branch}");
            if !r
                .specs
                .iter()
                .filter_map(|s| s.strip_prefix('^'))
                .any(|s| capture(s, &full).is_some())
            {
                branches.insert(branch);
            }
        }
        if branches.len() > 1 {
            return None;
        }
        if let Some(b) = branches.pop_first() {
            if owner.is_some() {
                return None;
            }
            owner = Some((r, b));
        }
    }
    owner
}
/// The folders of refs that `remotes` fetch branches to. An old commit can also be in thousands
/// of tags, which name no remote.
fn fetched(remotes: &[Remote]) -> BTreeSet<&str> {
    remotes
        .iter()
        .flat_map(|r| &r.specs)
        .filter_map(|spec| spec.trim_start_matches('+').split_once(':'))
        .filter(|(src, dst)| src.starts_with("refs/heads/") && dst.starts_with("refs/"))
        .filter_map(|(_, dst)| {
            let fixed = dst.split('*').next()?;
            Some(&fixed[..=fixed.rfind('/')?])
        })
        .collect()
}
/// A remote with a branch that holds the commit `head`, and that commit, or else what
/// [`select_file_target`] falls back to.
fn file_target(path: &Path, head: Option<String>) -> io::Result<Option<(Remote, String)>> {
    let names = lines(path, &["remote"])?;
    if names.lines().count() > 64 {
        return Err(invalid("Source link lookup supports up to 64 remotes"));
    }
    let mut remotes = Vec::new();
    for name in names.lines().filter(|n| safe_name(n)) {
        let url = lines(path, &["remote", "get-url", name])?;
        let specs = lines(
            path,
            &["config", "--get-all", &format!("remote.{name}.fetch")],
        )
        .unwrap_or_default();
        remotes.push(Remote::new(
            name.to_owned(),
            &url,
            specs.lines().map(str::to_owned).collect(),
        ));
    }
    let upstream = branch(path).ok().and_then(|b| {
        lines(
            path,
            &[
                "for-each-ref",
                "--format=%(upstream) %00%(upstream:remotename)",
                &format!("refs/heads/{b}"),
            ],
        )
        .ok()
    });
    let (tracking, preferred) = upstream
        .as_deref()
        .and_then(|s| s.split_once(" \0"))
        .unwrap_or(("", ""));
    let fetched = fetched(&remotes);
    let containing = if let Some(sha) = head.as_ref().filter(|_| !fetched.is_empty()) {
        check_oid(sha)?;
        let holds = format!("--contains={sha}");
        let mut args = vec![
            "for-each-ref",
            "--count=5001",
            &holds,
            "--format=%(refname)%00%(symref)",
        ];
        args.extend(fetched);
        let rows = lines(path, &args)?;
        if rows.lines().count() > 5000 {
            return Err(invalid("Source link lookup exceeds 5,000 refs"));
        }
        rows.lines()
            .filter_map(|s| s.strip_suffix('\0'))
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    let exists = |r: &str| lines(path, &["show-ref", "--verify", "--hash", r]).is_ok();
    let symbolic = |name: &str| {
        lines(
            path,
            &[
                "symbolic-ref",
                "--quiet",
                &format!("refs/remotes/{name}/HEAD"),
            ],
        )
        .ok()
    };
    Ok(select_file_target(
        remotes,
        (tracking, preferred),
        head.as_deref(),
        &containing,
        exists,
        symbolic,
    ))
}

/// Select a forge and published ref using the caller's local Git references.
pub fn select_file_target(
    mut remotes: Vec<Remote>,
    (tracking, preferred): (&str, &str),
    head: Option<&str>,
    containing: &[String],
    exists: impl Fn(&str) -> bool,
    symbolic: impl Fn(&str) -> Option<String>,
) -> Option<(Remote, String)> {
    remotes.sort_by_key(|r| {
        if r.name == preferred {
            0
        } else if r.name == "origin" {
            1
        } else {
            2
        }
    });
    if let Some(sha) = head {
        let published = containing
            .iter()
            .filter_map(|s| source(&remotes, s).map(|(remote, _)| remote.name.as_str()))
            .collect::<BTreeSet<_>>();
        if let Some(idx) = remotes
            .iter()
            .position(|r| !r.host.is_empty() && published.contains(r.name.as_str()))
        {
            return Some((remotes.remove(idx), sha.to_owned()));
        }
    }
    let exact = |r: &str| {
        source(&remotes, r)
            .filter(|(remote, _)| !remote.host.is_empty())
            .map(|(remote, b)| (remote.name.clone(), b))
    };
    let mut selected = (!tracking.is_empty() && exists(tracking))
        .then(|| exact(tracking))
        .flatten();
    remotes.sort_by_key(|r| r.name != "origin");
    for r in &remotes {
        if selected.is_some() {
            break;
        }
        if let Some(t) = symbolic(&r.name).filter(|t| exists(t)) {
            selected = source(&remotes, &t)
                .filter(|(remote, _)| remote.name == r.name && !remote.host.is_empty())
                .map(|(remote, b)| (remote.name.clone(), b));
        }
        if selected.is_none() && r.name == "origin" && !r.host.is_empty() {
            let normals = r
                .specs
                .iter()
                .filter(|s| !s.starts_with('^'))
                .collect::<Vec<_>>();
            if normals.len() == 1
                && normals[0].trim_start_matches('+') == "refs/heads/*:refs/remotes/origin/*"
            {
                for b in ["main", "master"] {
                    let t = format!("refs/remotes/origin/{b}");
                    if exists(&t) || exists(&format!("refs/heads/{b}")) {
                        selected = source(&remotes, &t)
                            .filter(|(r, _)| r.name == "origin")
                            .map(|(r, b)| (r.name.clone(), b));
                        if selected.is_some() {
                            break;
                        }
                    }
                }
            }
        }
    }
    selected.and_then(|(name, b)| remotes.into_iter().find(|r| r.name == name).map(|r| (r, b)))
}

pub fn file_url(
    path: &Path,
    relative: &str,
    line: u32,
    end: Option<u32>,
) -> io::Result<Option<String>> {
    checkout(path)?;
    file_url_with_target(relative, line, end, || {
        let head = lines(path, &["rev-parse", "--verify", "HEAD^{commit}"]).ok();
        file_target(path, head)
    })
}

/// Validate the file selector and format the source link with the resolved destination.
pub fn file_url_with_target(
    relative: &str,
    line: u32,
    end: Option<u32>,
    target: impl FnOnce() -> io::Result<Option<(Remote, String)>>,
) -> io::Result<Option<String>> {
    let rel = relative.replace('\\', "/");
    if line == 0
        || end == Some(0)
        || rel.len() > 4096
        || rel.chars().any(char::is_control)
        || rel.contains(':')
        || rel
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == ".." || crate::spelling::is_git(s.as_ref()))
    {
        return Err(invalid(
            "Specify a worktree-relative file and positive line numbers",
        ));
    }
    let Some((remote, reference)) = target()? else {
        return Ok(None);
    };
    let route = match remote.host {
        "gitlab.com" => "-/blob",
        "bitbucket.org" => "src",
        _ => "blob",
    };
    let mut url = format!(
        "https://{}/{}/{}/{}/{}",
        remote.host,
        remote.slug,
        route,
        encode(&reference),
        rel.split('/').map(encode).collect::<Vec<_>>().join("/")
    );
    let end = end.filter(|e| *e > line);
    if remote.host == "bitbucket.org" {
        url.push_str(&format!(
            "#{}-{line}",
            encode(rel.rsplit('/').next().unwrap())
        ));
        if let Some(e) = end {
            url.push_str(&format!(":{e}"));
        }
    } else {
        url.push_str(&format!("#L{line}"));
        if let Some(e) = end {
            url.push_str(&format!(
                "-{}{e}",
                if remote.host == "github.com" { "L" } else { "" }
            ));
        }
    }
    Ok(Some(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_link_is_only_made_for_a_host_that_is_github() {
        let github = Some(("github.com", "a/b".to_owned()));
        for address in [
            "https://me:x@github.com/a/b.git",
            "git+ssh://git@github.com/a/b",
            "ssh+git://git@github.com/a/b",
        ] {
            assert_eq!(parse(address), github, "{address}");
        }
        for address in [
            "https://github.com:8443/a/b",
            "https://ssh.github.com/a/b",
            "https://me@github.com@evil.example/a/b",
            "ssh://[evil.example]@github.com/a/b",
        ] {
            assert_eq!(parse(address), None, "{address}");
        }
    }

    #[test]
    fn a_commit_opens_where_a_fetched_branch_holds_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = crate::canonical_path(root.path())?;
        let git = |args: &[&str]| {
            let out = crate::git::git(&path).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Tester"]);
        git(&["config", "user.email", "tester@example.invalid"]);
        git(&["remote", "add", "origin", "git@github.com:me/app.git"]);
        git(&["remote", "add", "upstream", "https://gitlab.com/team/app"]);
        git(&["remote", "add", "own", "https://git.example.invalid/me/app"]);
        let commit = |name: &str| {
            git(&["commit", "-q", "--allow-empty", "-m", name]);
            git(&["rev-parse", "HEAD"])
        };
        let fetched = |branch: &str, id: &str| {
            git(&["update-ref", &format!("refs/remotes/{branch}"), id]);
        };
        let url = |id: &str| published_commit_url(&path, id);
        let shared = commit("shared");
        assert!(url(&shared).unwrap_err().to_string().contains("Push it"));
        fetched("origin/main", &shared);
        let theirs = commit("theirs");
        fetched("upstream/main", &theirs);
        git(&["switch", "-qc", "topic", &shared]);
        let mine = commit("mine");
        fetched("origin/topic", &mine);
        let elsewhere = commit("elsewhere");
        fetched("own/topic", &elsewhere);
        git(&["tag", "fetched"]);
        let fork = format!("https://github.com/me/app/commit/{shared}");
        assert_eq!(url(&shared)?, fork);
        assert_eq!(
            url(&mine)?,
            format!("https://github.com/me/app/commit/{mine}")
        );
        let page = |id: &str| format!("https://gitlab.com/team/app/-/commit/{id}");
        assert_eq!(url(&theirs)?, page(&theirs));
        // The branch that is checked out goes to the upstream, not to the fork.
        git(&["branch", "-q", "--set-upstream-to=upstream/main"]);
        assert_eq!(url(&shared)?, page(&shared));
        let local = commit("local");
        for unknown in [&elsewhere, &local] {
            assert!(url(unknown).unwrap_err().to_string().contains("Push it"));
        }
        // A remote can keep its branches in a place of its own.
        let mirror = "+refs/heads/*:refs/mirror/up-*";
        git(&["config", "--add", "remote.upstream.fetch", mirror]);
        git(&["update-ref", "refs/mirror/up-topic", &local]);
        assert_eq!(url(&local)?, page(&local));
        git(&["remote", "remove", "origin"]);
        git(&["remote", "remove", "upstream"]);
        git(&["remote", "remove", "own"]);
        assert!(url(&shared).unwrap_err().to_string().contains("Push it"));
        assert!(url("main").is_err());
        Ok(())
    }
}
