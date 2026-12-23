//! What a chat shows of a GitHub issue or pull request that a link names. A link is untrusted
//! text: only GitHub.com and the selected account's own host are ever asked.
use super::{
    PullAction,
    badges::{self, Outcome},
    instance::{Credential, PUBLIC, Target, token},
    invalid, people, read_json, remote_slug, request,
};
use crate::{
    accounts::{References, Service, selected_with_name},
    api::https_authority,
};
use reqwest::{Method, Url};
use serde_json::Value;
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";

/// An issue or pull request by its address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Link {
    web: String,
    repo: String,
    pub number: u64,
    pub pull: bool,
}

impl Link {
    pub fn parse(href: &str) -> Option<Self> {
        if href.len() > 4096 {
            return None;
        }
        let url = Url::parse(href).ok()?;
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let web = match url.origin().ascii_serialization() {
            web if web == "https://www.github.com" => PUBLIC.to_owned(),
            web => web,
        };
        let mut path = url.path_segments()?;
        let repo = format!("{}/{}", path.next()?, path.next()?);
        if remote_slug(&repo) != Some(repo.as_str()) {
            return None;
        }
        let pull = match path.next()? {
            "pull" => true,
            "issues" => false,
            _ => return None,
        };
        let digits = path.next()?;
        let number = digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())
            .flatten()
            .filter(|n| (1..=i32::MAX as u64).contains(n))?;
        Some(Self {
            web,
            repo,
            number,
            pull,
        })
    }

    /// The address as GitHub writes it.
    pub fn url(&self) -> String {
        let kind = if self.pull { "pull" } else { "issues" };
        format!("{}/{}/{kind}/{}", self.web, self.repo, self.number)
    }

    /// `owner/name`.
    pub fn repository(&self) -> &str {
        &self.repo
    }

    fn same(&self, target: &Target) -> bool {
        target.web == self.web && target.slug.eq_ignore_ascii_case(&self.repo)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub pull: bool,
    /// `Open`, `Draft`, `Merged` or `Closed`, or why an issue was closed.
    pub state: &'static str,
    pub title: String,
    pub author: Option<String>,
    pub updated: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub comments: u64,
    pub labels: Vec<String>,
    /// The checks of an open pull request, when the account can read them.
    pub checks: Option<Outcome>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The link names the checkout's own repository: its origin, or the upstream it is a fork of.
    pub own: bool,
    pub preview: Option<Preview>,
}

/// Reads the item with the account selected for the checkout.
pub fn find(path: &Path, link: &Link) -> Found {
    let Ok(named) = selected_with_name(Service::Github, path) else {
        return Found::default();
    };
    let account = named.as_ref().map(|(_, refs)| refs);
    let own = ["origin", "upstream"].into_iter().any(|remote| {
        Target::from_checkout(path, remote, account).is_ok_and(|target| link.same(&target))
    });
    let preview = source(link, account)
        .and_then(|(target, credential)| {
            let token = match credential {
                Some(credential) => token(credential.as_ref())?,
                None => None,
            };
            read_at(&target.base, link, token.as_deref())
        })
        .ok();
    Found { own, preview }
}

/// Where the link is read, and with which credential: the account's on its own host, the
/// environment's when no account is selected, and none on GitHub.com beside an Enterprise account.
fn source(
    link: &Link,
    account: Option<&References>,
) -> io::Result<(Target, Option<Option<Credential>>)> {
    let host = account.and_then(|a| a.github_host.as_deref());
    let web = https_authority(host.unwrap_or("github.com"))?
        .origin()
        .ascii_serialization();
    let remote = format!("{}/{}", link.web, link.repo);
    if web == link.web {
        let target = Target::from_origin(&remote, account)?;
        return Ok((target, Some(account.map(Credential::from_refs))));
    }
    // Any other host is refused here.
    Ok((Target::from_origin(&remote, None)?, None))
}

fn read_at(base: &str, link: &Link, token: Option<&str>) -> io::Result<Preview> {
    let mismatch = || invalid("GitHub returned a different or incomplete work item.");
    let ours = |name: Option<&str>| name.is_some_and(|n| n.eq_ignore_ascii_case(&link.repo));
    let mut pull = link.pull;
    let mut item = Value::Null;
    if !pull {
        let suffix = format!("/issues/{}", link.number);
        item = read_json(request(Method::GET, base, &suffix, ACCEPT, None, token)?)?;
        // GitHub answers for a pull request under its issue address too.
        pull = item["pull_request"].is_object();
        let repo = item["repository_url"]
            .as_str()
            .and_then(|url| url.rsplit_once("/repos/"));
        if !ours(repo.map(|(_, name)| name)) {
            return Err(mismatch());
        }
    }
    if pull {
        item = PullAction::Show(link.number).send(&format!("{base}/pulls"), token)?;
        if !ours(item["base"]["repo"]["full_name"].as_str()) {
            return Err(mismatch());
        }
    }
    if item["number"].as_u64() != Some(link.number) {
        return Err(mismatch());
    }
    let open = item["state"] == "open";
    let state = match (open, pull) {
        (true, true) if item["draft"] == true => "Draft",
        (true, _) => "Open",
        (false, true) if item["merged"] == true || item["merged_at"].is_string() => "Merged",
        (false, true) => "Closed",
        (false, false) => match item["state_reason"].as_str() {
            Some("completed") => "Completed",
            Some("not_planned") => "Not planned",
            Some("duplicate") => "Duplicate",
            _ => "Closed",
        },
    };
    let checks = item["head"]["sha"].as_str().filter(|_| pull && open);
    let checks = checks.and_then(|head| {
        // The title still shows when the account may not read the checks.
        let page = [(link.number, Some(head.to_owned()))];
        let found = badges::fetch(base, &link.repo, &page, token).ok()?;
        Some(found.get(&link.number)?.outcome)
    });
    let line = |text: &Value| {
        let words = text.as_str()?.split_whitespace().collect::<Vec<_>>();
        Some(words.join(" ")).filter(|text| !text.is_empty())
    };
    let count = |name: &str| item[name].as_u64().unwrap_or(0);
    Ok(Preview {
        pull,
        state,
        title: line(&item["title"]).ok_or_else(mismatch)?,
        author: line(&item["user"]["login"]),
        updated: line(&item["updated_at"]),
        additions: count("additions"),
        deletions: count("deletions"),
        comments: count("comments"),
        labels: people::names(&item, people::Kind::Label),
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use serde_json::json;

    fn link(href: &str) -> Link {
        Link::parse(href).unwrap()
    }

    #[test]
    fn only_an_https_issue_or_pull_request_address_is_a_link() {
        let pull = link("https://www.github.com/Acme/App/pull/12/files?w=1#diff");
        assert_eq!(pull.url(), "https://github.com/Acme/App/pull/12");
        assert!(!link("https://ghe.example:8443/acme/app/issues/3").pull);
        for href in [
            "http://github.com/acme/app/pull/12",
            "https://user@github.com/acme/app/pull/12",
            "https://github.com/acme/app/pull/new/branch",
            "https://github.com/acme/app/pull/+12",
            "https://github.com/acme/app/pull/0",
            "https://github.com/acme/app/pulls",
            "https://github.com/acme%2fapp/x/pull/12",
            "https://gitlab.com/acme/app/-/issues/12",
            "acme/app#12",
        ] {
            assert_eq!(Link::parse(href), None, "{href}");
        }
    }

    #[test]
    fn a_credential_is_sent_to_its_own_host_only_and_no_other_host_is_asked() {
        let public = link("https://github.com/acme/app/pull/12");
        let enterprise = link("https://ghe.example/acme/app/pull/12");
        let other = link("https://github.com.evil.example/acme/app/pull/12");
        let account = |host: &str| -> References {
            serde_json::from_value(json!({"githubHost":host,"tokenEnv":"GH_TEST"})).unwrap()
        };
        let read = |link: &Link, account: Option<&References>| {
            let (target, credential) = source(link, account).ok()?;
            Some((target.base, credential.map(|c| c.is_some())))
        };
        let api = "https://api.github.com/repos/acme/app".to_owned();
        assert_eq!(read(&public, None), Some((api.clone(), Some(false))));
        assert_eq!(
            read(&public, Some(&account("github.com"))),
            Some((api.clone(), Some(true)))
        );
        let ghe = account("ghe.example");
        assert_eq!(read(&public, Some(&ghe)), Some((api, None)));
        let base = "https://ghe.example/api/v3/repos/acme/app".to_owned();
        assert_eq!(read(&enterprise, Some(&ghe)), Some((base, Some(true))));
        assert_eq!(read(&enterprise, None), None);
        for account in [None, Some(&ghe)] {
            assert_eq!(read(&other, account), None);
        }
    }

    #[test]
    fn a_pull_request_is_read_with_the_checks_of_its_head() {
        let sha = "a".repeat(40);
        let pull = json!({"number":12,"state":"open","draft":false,"title":"Fix\n the  build",
            "user":{"login":"mona"},"updated_at":"2026-01-02T03:04:05Z","additions":5,"deletions":2,
            "head":{"sha":sha},"base":{"repo":{"full_name":"Acme/App"}}});
        let checks = json!({"data":{"repository":{"nameWithOwner":"Acme/App","p0":{
            "number":12,"headRefOid":sha,"statusCheckRollup":{"state":"FAILURE"}}}}});
        let issue = json!({"number":12,"pull_request":{},"state":"open","title":"Fix",
            "repository_url":"https://api.github.com/repos/Acme/App"});
        // The issue address of a pull request leads to the same preview.
        let steps = [&issue, &pull, &checks].map(|v| (200, v.to_string()));
        let (found, wire) = serve(steps.to_vec(), |server| {
            let base = format!("{server}/repos/acme/app");
            read_at(
                &base,
                &link("https://github.com/acme/app/issues/12"),
                Some("t"),
            )
        });
        let found = found.unwrap();
        assert_eq!(
            (found.state, found.title.as_str()),
            ("Open", "Fix the build")
        );
        assert_eq!((found.additions, found.deletions), (5, 2));
        assert_eq!(found.checks, Some(Outcome::Failing));
        assert!(found.pull);
        let asked = wire.iter().map(|r| r.target.as_str()).collect::<Vec<_>>();
        assert_eq!(
            asked,
            [
                "/repos/acme/app/issues/12",
                "/repos/acme/app/pulls/12",
                "/graphql"
            ]
        );

        // Checks that cannot be read leave the rest; a reply for another repository is refused.
        let steps = vec![(200, pull.to_string()), (403, "{}".into())];
        let here = link("https://github.com/acme/app/pull/12");
        let (found, _) = serve(steps, |server| {
            read_at(&format!("{server}/repos/acme/app"), &here, Some("t"))
        });
        assert_eq!(found.unwrap().checks, None);
        let there = link("https://github.com/acme/other/pull/12");
        let (found, _) = serve(vec![(200, pull.to_string())], |server| {
            read_at(&format!("{server}/repos/acme/other"), &there, None)
        });
        assert!(found.is_err());
    }

    #[test]
    fn a_closed_issue_says_why_and_a_finished_pull_request_asks_for_no_checks() {
        let issue = json!({"number":3,"state":"closed","state_reason":"not_planned","title":"Old",
            "comments":4,"labels":[{"name":"bug"}],
            "repository_url":"https://api.github.com/repos/acme/app"});
        let (found, _) = serve(vec![(200, issue.to_string())], |server| {
            let link = link("https://github.com/acme/app/issues/3");
            read_at(&format!("{server}/repos/acme/app"), &link, Some("t"))
        });
        let found = found.unwrap();
        assert_eq!((found.state, found.comments), ("Not planned", 4));
        assert_eq!(found.labels, ["bug"]);
        let pull = json!({"number":4,"state":"closed","merged_at":"2026-01-02T03:04:05Z",
            "title":"Done","head":{"sha":"a".repeat(40)},
            "base":{"repo":{"full_name":"acme/app"}}});
        let (found, wire) = serve(vec![(200, pull.to_string())], |server| {
            let link = link("https://github.com/acme/app/pull/4");
            read_at(&format!("{server}/repos/acme/app"), &link, Some("t"))
        });
        assert_eq!(found.unwrap().state, "Merged");
        assert_eq!(wire.len(), 1);
    }

    #[test]
    fn a_link_is_the_checkout_s_own_only_at_its_origin_or_upstream() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let git =
            |args: &[&str]| crate::git::checked(crate::git::git(dir.path()).args(args).output()?);
        git(&["init", "-q"])?;
        git(&["remote", "add", "origin", "git@github.com:mona/App.git"])?;
        git(&["remote", "add", "upstream", "https://github.com/acme/app"])?;
        let own = |href: &str| {
            ["origin", "upstream"].into_iter().any(|remote| {
                Target::from_checkout(dir.path(), remote, None)
                    .is_ok_and(|target| link(href).same(&target))
            })
        };
        assert!(own("https://github.com/Mona/app/pull/1"));
        assert!(own("https://github.com/acme/app/pull/1"));
        assert!(!own("https://github.com/other/app/pull/1"));
        assert!(!own("https://ghe.example/acme/app/pull/1"));
        Ok(())
    }
}
