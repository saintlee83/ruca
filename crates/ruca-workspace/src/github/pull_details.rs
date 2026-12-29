//! Pages for a pull request selected in the desktop app, and what is written from them.
//! A page belongs to the repository, PR, base and head that were shown in the header.

pub mod files;
pub mod lifecycle;
pub mod line_comment;
pub mod marks;
mod merge;
pub use merge::Reviewed;
pub mod reply;
pub mod stack;

use super::{
    ApiPull, PullAction, PullRequest, access, address_of, checks, invalid, read_json, remote_with,
    repository_url, request, status, token, upstream_url,
};
use crate::{
    accounts::Access,
    index::remote::{Online, reading},
};
use reqwest::{Method, blocking::Response, header::LINK};
use serde_json::Value;
use std::{collections::HashSet, io, path::Path, time::Duration};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision {
    pub repo: String,
    pub number: u64,
    pub head: String,
    base: String,
    id: u64,
}

pub struct Header {
    pub revision: Revision,
    pub item: Value,
    /// The account that read this page. Without it the pull request cannot be merged.
    pub access: Option<Access>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Collection {
    Comments,
    Reviews,
    Threads,
    Files,
}

impl Collection {
    /// What one text of it is called.
    pub fn said(self) -> &'static str {
        match self {
            Self::Reviews => "review",
            _ => "comment",
        }
    }
}

pub struct Page {
    pub items: Vec<Value>,
    pub next: Option<u32>,
}

fn repository(base: &str) -> io::Result<&str> {
    base.rsplit_once("/repos/")
        .map(|(_, name)| name)
        .ok_or_else(|| invalid("Expected a GitHub repository"))
}

/// Preserve the source of the Changes list so a remote change cannot silently
/// substitute the same PR number in a different project when its row is opened.
pub struct Open {
    pub repo: String,
    pub rows: Vec<PullRequest>,
    /// GitHub has more open pull requests than these.
    pub more: bool,
}

pub fn list(path: &Path) -> io::Result<Open> {
    list_at(&repository_url(path)?, token(path)?.as_deref())
}

fn list_at(base: &str, token: Option<&str>) -> io::Result<Open> {
    let response = request(
        Method::GET,
        base,
        "/pulls?state=open&per_page=100",
        "application/vnd.github+json",
        None,
        token,
    )?;
    let more = has_next(&response);
    let rows: Vec<ApiPull> = read_json(response)?;
    Ok(Open {
        repo: repository(base)?.to_owned(),
        rows: rows.into_iter().map(Into::into).collect(),
        more,
    })
}

fn has_next(response: &Response) -> bool {
    let links = response.headers().get(LINK).and_then(|v| v.to_str().ok());
    links.is_some_and(|s| s.split(',').any(|part| part.contains("rel=\"next\"")))
}

impl Header {
    /// Reads it from `repo`, which has to be origin or upstream, or without one from origin.
    pub fn read(path: &Path, number: u64, repo: Option<&str>) -> io::Result<Self> {
        let base = match repo {
            Some(repo) => address_of(path, repo)?,
            None => repository_url(path)?,
        };
        Self::read_signed_in(path, &base, number)
    }

    /// The one that a plain `#number` means: upstream's, for that is where a fork's work goes, or
    /// else origin's.
    pub fn find(path: &Path, number: u64) -> io::Result<Self> {
        let (origin, access) = (repository_url(path)?, access(path)?);
        let upstream = upstream_url(path).ok().flatten();
        let found = Self::find_at(upstream, &origin, number, access.token.as_deref())?;
        Ok(Self {
            access: Some(access),
            ..found
        })
    }

    fn find_at(
        upstream: Option<String>,
        origin: &str,
        number: u64,
        token: Option<&str>,
    ) -> io::Result<Self> {
        match upstream.map(|base| Self::read_at(&base, number, token)) {
            None => {}
            // Any other failure must not end at another pull request with this number.
            Some(Err(error)) if status(&error) == Some(404) => {}
            Some(found) => return found,
        }
        Self::read_at(origin, number, token)
    }

    pub fn read_remote(
        path: &Path,
        remote: &str,
        number: u64,
        expected_repo: Option<&str>,
    ) -> io::Result<Self> {
        if !matches!(remote, "origin" | "upstream") {
            return Err(invalid("Choose origin or upstream."));
        }
        let base = super::remote_repository(path, remote)?;
        let selected = repository(&base)?;
        if expected_repo.is_some_and(|repo| !selected.eq_ignore_ascii_case(repo)) {
            return Err(invalid(format!(
                "The remote {remote} has another repository now. Refresh the pull requests."
            )));
        }
        Self::read_signed_in(path, &base, number)
    }

    /// [`Self::read_remote`], until `online` is stopped.
    pub fn read_until(
        path: &Path,
        remote: &'static str,
        number: u64,
        expected_repo: &str,
        online: &Online,
    ) -> io::Result<Self> {
        let (path, repo) = (path.to_owned(), expected_repo.to_owned());
        reading(online, move || {
            Self::read_remote(&path, remote, number, Some(&repo))
        })
    }

    fn read_signed_in(path: &Path, base: &str, number: u64) -> io::Result<Self> {
        let access = access(path)?;
        Ok(Self {
            access: Some(access.clone()),
            ..Self::read_at(base, number, access.token.as_deref())?
        })
    }

    pub(super) fn read_at(base: &str, number: u64, token: Option<&str>) -> io::Result<Self> {
        let item = PullAction::Show(number).send(&format!("{base}/pulls"), token)?;
        let revision = Revision::from_item(repository(base)?, number, &item)?;
        Ok(Self {
            revision,
            item,
            access: None,
        })
    }
}

impl Revision {
    pub fn from_item(repo: &str, number: u64, item: &Value) -> io::Result<Self> {
        let mismatch = || invalid("GitHub returned a different or incomplete pull request.");
        if number == 0
            || item["number"].as_u64() != Some(number)
            || !item["base"]["repo"]["full_name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(repo))
        {
            return Err(mismatch());
        }
        let sha = |side: &str| {
            item[side]["sha"]
                .as_str()
                .filter(|sha| checks::valid_check_head(sha))
                .map(str::to_ascii_lowercase)
                .ok_or_else(mismatch)
        };
        Ok(Self {
            repo: repo.to_ascii_lowercase(),
            number,
            id: item["id"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(mismatch)?,
            head: sha("head")?,
            base: sha("base")?,
        })
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.repo, self.number)
    }

    /// The same pull request, at any head or base.
    pub(super) fn check_pull(&self, item: &Value) -> io::Result<()> {
        if Self::from_item(&self.repo, self.number, item)?.id != self.id {
            return Err(invalid("GitHub returned a different pull request."));
        }
        Ok(())
    }

    /// The REST address of its repository.
    fn address(&self, path: &Path) -> io::Result<String> {
        address_of(path, &self.repo)
    }

    /// Fetch only the reviewed ref, then confirm the origin and exact revision
    /// before letting a caller use the commit as a checkout base.
    pub fn fetch_head(
        &self,
        profile: &Path,
        path: &Path,
        remote: &str,
        online: &Online,
    ) -> io::Result<String> {
        let verify = || self.verify_remote(path, remote);
        verify()?;
        let number = u32::try_from(self.number)
            .ok()
            .and_then(std::num::NonZeroU32::new)
            .ok_or_else(|| invalid("Expected a positive pull request number"))?;
        let (_, head) =
            crate::index::remote::review_head(profile, path, remote, "pr", number, online)?;
        verify()?;
        if !head.eq_ignore_ascii_case(&self.head) {
            return Err(invalid(
                "The pull request changed during fetch. Refresh it in Tasks.",
            ));
        }
        Ok(head)
    }

    /// Fetches the branch this pull request goes into, without a question and within `limit`.
    pub fn fetch_base(
        &self,
        profile: &Path,
        path: &Path,
        branch: &str,
        limit: Duration,
    ) -> io::Result<()> {
        let remote = remote_with(path, &self.repo)?;
        let online = Online::default();
        crate::index::remote::fetch_base(profile, path, remote, branch, Some(limit), &online)
            .map(drop)
    }

    fn verify_remote(&self, path: &Path, remote: &str) -> io::Result<()> {
        if !matches!(remote, "origin" | "upstream")
            || !repository(&super::remote_repository(path, remote)?)?
                .eq_ignore_ascii_case(&self.repo)
        {
            return Err(invalid(
                "The GitHub remote changed. Refresh the pull request.",
            ));
        }
        Ok(())
    }

    pub fn page(&self, path: &Path, source: Collection, page: u32) -> io::Result<Page> {
        self.page_at(&self.address(path)?, token(path)?.as_deref(), source, page)
    }

    fn page_at(
        &self,
        base: &str,
        token: Option<&str>,
        source: Collection,
        page: u32,
    ) -> io::Result<Page> {
        use Collection::*;
        if page == 0 || source == Files && page > 30 {
            return Err(invalid("Invalid GitHub pull request page."));
        }
        let number = self.number;
        let suffix = match source {
            Comments => format!("/issues/{number}/comments"),
            Reviews => format!("/pulls/{number}/reviews"),
            Threads => format!("/pulls/{number}/comments"),
            Files => format!("/pulls/{number}/files"),
        };
        let response = request(
            Method::GET,
            base,
            &format!("{suffix}?per_page=100&page={page}"),
            "application/vnd.github+json",
            None,
            token,
        )?;
        let more = has_next(&response);
        let items: Vec<Value> = read_json(response)?;
        if items.len() > 100 || (more && items.is_empty()) {
            return Err(invalid("Unexpected GitHub pull request page size."));
        }
        let api = format!("https://api.github.com/repos/{}", self.repo);
        let (field, expected) = if source == Comments {
            ("issue_url", format!("{api}/issues/{number}"))
        } else {
            ("pull_request_url", format!("{api}/pulls/{number}"))
        };
        let mut seen = HashSet::new();
        let mut files = HashSet::new();
        for item in &items {
            if source == Files {
                let file = item["filename"]
                    .as_str()
                    .ok_or_else(|| invalid("Missing pull request file name."))?;
                if file.split('/').any(|part| matches!(part, "" | "." | ".."))
                    || !files.insert(file)
                {
                    return Err(invalid("Invalid or repeated pull request file."));
                }
            } else if !item[field]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&expected))
                || item["id"]
                    .as_u64()
                    .is_none_or(|id| id == 0 || !seen.insert(id))
            {
                return Err(invalid(
                    "GitHub returned comments or reviews outside this pull request.",
                ));
            }
        }
        // File pages do not carry the PR head. Verify again before publishing the page.
        if Header::read_at(base, number, token)?.revision != *self {
            return Err(invalid(
                "The pull request changed. Refresh to review the new revision.",
            ));
        }
        let next = if more && (source != Files || page < 30) {
            page.checked_add(1)
        } else {
            None
        };
        Ok(Page { items, next })
    }

    pub fn checks(&self, path: &Path) -> io::Result<checks::Report> {
        let remote = remote_with(path, &self.repo)?;
        let report = checks::read_from(path, remote, self.number, Some(&self.head))?;
        self.verify_remote(path, remote)?;
        if report.number != self.number || !report.head_sha.eq_ignore_ascii_case(&self.head) {
            return Err(invalid(
                "The checks belong to another pull request revision.",
            ));
        }
        Ok(report)
    }

    pub fn check_details(
        &self,
        path: &Path,
        run: checks::details::RunSelection<'_>,
    ) -> io::Result<Value> {
        let remote = remote_with(path, &self.repo)?;
        let details = checks::details::read_from(
            path,
            remote,
            checks::details::Selection {
                number: self.number,
                commit: Some(&self.head),
                check_run: run.check_run,
                workflow_run: run.workflow_run,
                name: run.name,
                url: run.url,
            },
        )?;
        self.verify_remote(path, remote)?;
        Ok(details)
    }

    /// Reruns finished GitHub Actions runs of this head and returns how many were started.
    /// `reviewed` is the account that read the page.
    pub fn rerun(
        &self,
        path: &Path,
        reviewed: Option<&Access>,
        failed_only: bool,
    ) -> io::Result<usize> {
        let base = self.address(path)?;
        let access = access(path)?;
        if reviewed != Some(&access) {
            return Err(invalid(
                "The GitHub account changed after you opened this pull request, so nothing was rerun. Refresh it and try again.",
            ));
        }
        checks::rerun::reviewed::rerun(
            &base,
            self.number,
            &self.head,
            failed_only,
            access.token.as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{serve, serve_raw};
    use serde_json::json;

    fn item() -> Value {
        json!({"id":42,"number":7,"title":"Fix search","head":{"sha":"a".repeat(40)},"base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}}})
    }
    fn selected() -> Revision {
        Revision::from_item("owner/repo", 7, &item()).unwrap()
    }

    #[test]
    fn only_the_selected_repository_and_full_commit_ids_form_a_revision() {
        assert_eq!(selected().url(), "https://github.com/owner/repo/pull/7");
        assert!(Revision::from_item("other/repo", 7, &item()).is_err());
        assert!(Revision::from_item("owner/repo", 8, &item()).is_err());
        let mut incomplete = item();
        incomplete["head"]["sha"] = "abcdef".into();
        assert!(Revision::from_item("owner/repo", 7, &incomplete).is_err());
    }

    #[test]
    fn a_plain_number_is_upstreams_and_origins_only_if_upstream_has_no_such() {
        let of = |repo: &str| {
            let mut item = item();
            item["base"]["repo"]["full_name"] = repo.into();
            (200, item.to_string())
        };
        let no = |status| (status, "{}".to_owned());
        for (steps, upstream, expected) in [
            (vec![of("team/app")], true, Some("team/app")),
            (vec![no(404), of("me/app")], true, Some("me/app")),
            (vec![of("me/app")], false, Some("me/app")),
            // Which #7 was meant is not known.
            (vec![no(403)], true, None),
        ] {
            let count = steps.len();
            let (found, requests) = serve(steps, |server| {
                let upstream = upstream.then(|| format!("{server}/repos/team/app"));
                Header::find_at(upstream, &format!("{server}/repos/me/app"), 7, None)
            });
            assert_eq!(requests.len(), count);
            match found {
                Ok(header) => assert_eq!(Some(&*header.revision.repo), expected),
                // The refusal itself, and not that origin did not answer.
                Err(error) => assert_eq!((status(&error), expected), (Some(403), None)),
            }
        }
    }

    #[test]
    fn the_open_list_says_when_github_has_more() {
        let rows = json!([{"number":7,"title":"Seven",
            "head":{"ref":"fix"},"base":{"ref":"main"}}]);
        for link in [
            None,
            Some("<https://api.github.com/x?page=2>; rel=\"next\""),
        ] {
            let headers = link.map(|link| ("Link".into(), link.into()));
            let reply = (
                200,
                headers.into_iter().collect(),
                rows.to_string().into_bytes(),
            );
            let (list, requests) = serve_raw(vec![reply], |origin| {
                list_at(&format!("{origin}/repos/owner/repo"), None)
            });
            let list = list.unwrap();
            assert_eq!((&*list.repo, list.rows[0].number), ("owner/repo", 7));
            assert_eq!(list.more, link.is_some());
            assert_eq!(
                requests[0].target,
                "/repos/owner/repo/pulls?state=open&per_page=100"
            );
        }
    }

    #[test]
    fn page_reads_are_get_only_and_recheck_the_reviewed_revision() {
        let body = json!([{"id":99,"pull_request_url":"https://api.github.com/repos/owner/repo/pulls/7","path":"src/main.rs","line":34,"body":"Check the first branch."}]);
        let responses = vec![
            (
                200,
                vec![(
                    "Link".into(),
                    r#"<https://example.invalid/interloper>; rel="next""#.into(),
                )],
                body.to_string().into_bytes(),
            ),
            (200, vec![], item().to_string().into_bytes()),
        ];
        let (result, requests) = serve_raw(responses, |origin| {
            selected().page_at(
                &format!("{origin}/repos/owner/repo"),
                None,
                Collection::Threads,
                2,
            )
        });
        let page = result.unwrap();
        assert_eq!(page.next, Some(3));
        assert_eq!(page.items[0]["line"], 34);
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|request| request.method == "GET"));
        assert_eq!(
            requests[0].target,
            "/repos/owner/repo/pulls/7/comments?per_page=100&page=2"
        );
        assert_eq!(requests[1].target, "/repos/owner/repo/pulls/7");
    }

    #[test]
    fn refusing_unrelated_comments_and_files_of_a_moved_head_or_base() {
        let (_, requests) = serve(
            vec![(
                200,
                json!([{"id":10,"issue_url":"https://api.github.com/repos/owner/repo/issues/8"}])
                    .to_string(),
            )],
            |origin| {
                assert!(
                    selected()
                        .page_at(
                            &format!("{origin}/repos/owner/repo"),
                            None,
                            Collection::Comments,
                            1
                        )
                        .is_err()
                );
            },
        );
        assert_eq!(requests.len(), 1);
        for side in ["head", "base"] {
            let mut changed = item();
            changed[side]["sha"] = "c".repeat(40).into();
            let (_, requests) = serve(
                vec![
                    (200, json!([{"filename":"a/file.rs"}]).to_string()),
                    (200, changed.to_string()),
                ],
                |origin| {
                    let err = selected()
                        .page_at(
                            &format!("{origin}/repos/owner/repo"),
                            None,
                            Collection::Files,
                            1,
                        )
                        .err()
                        .unwrap();
                    assert!(err.to_string().contains("changed"));
                },
            );
            assert_eq!(requests.len(), 2);
        }
    }
}
