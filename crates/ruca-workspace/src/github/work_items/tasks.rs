//! One repository and one kind per desktop Tasks list. The CLI's mixed lists retain
//! their separate plain-title search contract.

use super::{ACCEPT, Source, invalid, read_json, request, search_rows, token};
use crate::github::issues::Remote;
use reqwest::{Method, Url, header::LINK};
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

// Orca's fetch budget for a single repository. The last search page is partial.
const PAGE_SIZE: u16 = 36;
const MAX_RESULTS: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Issue,
    PullRequest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    kind: Kind,
    terms: Vec<String>,
}

#[derive(Debug)]
pub struct Page {
    pub rows: Vec<Value>,
    pub pages: u32,
    /// The search API returns a count. The ordinary pulls API returns page links.
    pub total: Option<u64>,
}

impl Query {
    pub fn open(kind: Kind) -> Self {
        Self {
            kind,
            terms: vec![],
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn terms(&self) -> &[String] {
        &self.terms
    }

    /// Keep exact phrases and label names together. Reject conflicting scopes and
    /// boolean groups before any request. The repository always comes from Git.
    pub fn parse(kind: Kind, raw: &str) -> io::Result<Self> {
        if raw.len() > 1024 || raw.chars().any(char::is_control) || raw.contains('\\') {
            return Err(invalid(
                "Use up to 1024 bytes of single-line GitHub search text without backslashes.",
            ));
        }
        let mut query = Self::open(kind);
        let mut quoted = false;
        let words = raw.split(|c: char| {
            if c == '"' {
                quoted = !quoted;
            }
            !quoted && c.is_whitespace()
        });
        let mut state = None;
        let mut text_len = 0;
        let pr = kind == Kind::PullRequest;
        for word in words.filter(|word| !word.is_empty()) {
            // A colon inside a quoted phrase is text. In label:"area: UI",
            // only the first colon separates the qualifier from its value.
            let qualifier = if word.starts_with('"') {
                None
            } else {
                word.split_once(':')
            };
            let Some((key, value)) = qualifier else {
                if !valid_value(word)
                    || matches!(word.to_ascii_uppercase().as_str(), "OR" | "AND" | "NOT")
                {
                    return Err(invalid(
                        "Use words or quoted phrases without boolean operators.",
                    ));
                }
                if text_len > 0 {
                    text_len += 1;
                }
                text_len += word.chars().count();
                if text_len > 256 {
                    return Err(invalid(
                        "GitHub search text is limited to 256 characters, excluding qualifiers.",
                    ));
                }
                query.terms.push(word.to_owned());
                continue;
            };
            let key = key.to_ascii_lowercase();
            let lower = value.to_ascii_lowercase();
            let term = match (key.as_str(), lower.as_str()) {
                ("type" | "is", "pr" | "pull-request") if pr => continue,
                ("type" | "is", "issue") if !pr => continue,
                ("is" | "state", "open" | "closed" | "all" | "merged")
                    if pr || lower != "merged" =>
                {
                    if state.replace(lower).is_some() {
                        return Err(invalid("Choose just one GitHub state."));
                    }
                    continue;
                }
                ("is", "draft") if pr => "draft:true".into(),
                ("draft", "true" | "false") if pr => format!("draft:{lower}"),
                (
                    "author" | "assignee" | "mentions" | "involves" | "label" | "-label"
                    | "milestone",
                    _,
                ) if valid_value(value) => format!("{key}:{value}"),
                ("review-requested" | "reviewed-by" | "base" | "head", _)
                    if pr && valid_value(value) =>
                {
                    format!("{key}:{value}")
                }
                ("in", "title" | "body" | "comments" | "title,body" | "title,body,comments") => {
                    format!("in:{lower}")
                }
                ("repo" | "org" | "user", _) => {
                    return Err(invalid(
                        "Search is limited to this workspace’s GitHub origin. Remove the repository or owner qualifier.",
                    ));
                }
                _ => {
                    return Err(invalid(format!(
                        "Unsupported GitHub filter in this view: {word}"
                    )));
                }
            };
            if !query.terms.contains(&term) {
                query.terms.push(term);
            }
        }
        if quoted {
            return Err(invalid("Close the quoted search phrase."));
        }
        match state.as_deref() {
            Some("all") => query.terms.insert(0, "state:all".into()),
            Some("closed") => query.terms.insert(0, "is:closed".into()),
            Some("merged") => query.terms.insert(0, "is:merged".into()),
            _ => {}
        }
        Ok(query)
    }

    pub fn read(&self, path: &Path, page: u32) -> io::Result<Page> {
        let (base, _) = Source::Origin.resolve(path)?;
        self.read_at(&base, page, token(path)?.as_deref())
    }

    /// Read the selected issue source without changing the PR list's origin.
    /// Retain the repository even when no rows matched the current query.
    pub fn read_issues(
        &self,
        path: &Path,
        page: u32,
        remote: Remote,
    ) -> io::Result<(String, Page)> {
        if self.kind != Kind::Issue {
            return Err(invalid("The issue source only applies to GitHub issues."));
        }
        let selection = remote.selection(path)?;
        let result = self.read_at(&selection.target.base, page, selection.token.as_deref())?;
        if remote.selection(path)? != selection {
            return Err(invalid(
                "The selected GitHub repository or account changed. Refresh the Tasks list.",
            ));
        }
        Ok((selection.target.slug, result))
    }

    fn read_at(&self, base: &str, page: u32, token: Option<&str>) -> io::Result<Page> {
        if page == 0 {
            return Err(invalid("GitHub pages start at 1."));
        }
        let (_, repo) = base
            .rsplit_once("/repos/")
            .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?;
        if self.kind == Kind::PullRequest && self.terms.is_empty() {
            return open_pulls(base, repo, page, token);
        }
        let offset = u64::from(page - 1) * u64::from(PAGE_SIZE);
        if offset >= MAX_RESULTS {
            return Err(invalid(
                "GitHub search only returns the first 1,000 results.",
            ));
        }
        if token.is_none()
            && self
                .terms
                .iter()
                .any(|term| term.to_ascii_lowercase().ends_with(":@me"))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub needs a signed-in account for @me filters.",
            ));
        }
        let kind = if self.kind == Kind::Issue {
            "issue"
        } else {
            "pr"
        };
        let mut filter = match self.terms.first().map(String::as_str) {
            Some("state:all" | "is:closed" | "is:merged") => String::new(),
            _ => " is:open".to_owned(),
        };
        for term in self.terms.iter().filter(|term| *term != "state:all") {
            filter.push(' ');
            filter.push_str(term);
        }
        let (rows, total) = search_rows(base, repo, kind, &filter, page, PAGE_SIZE, token)?;
        if offset + rows.len() as u64 > MAX_RESULTS
            || rows.iter().any(|item| !item["title"].is_string())
        {
            return Err(invalid("Invalid GitHub search results."));
        }
        Ok(Page {
            rows,
            pages: total.min(MAX_RESULTS).div_ceil(u64::from(PAGE_SIZE)).max(1) as u32,
            total: Some(total),
        })
    }
}

fn valid_value(word: &str) -> bool {
    if let Some(phrase) = word.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        !phrase.trim().is_empty() && !phrase.contains('"')
    } else {
        !word.is_empty() && !word.contains(['"', '(', ')', ':'])
    }
}

/// Preserve branch names on the unfiltered PR list without fetching every PR separately.
/// Only the page number is taken from Link. Each request still resolves the Git origin.
fn open_pulls(base: &str, repo: &str, page: u32, token: Option<&str>) -> io::Result<Page> {
    let response = request(
        Method::GET,
        base,
        &format!("/pulls?state=open&per_page={PAGE_SIZE}&page={page}&sort=updated&direction=desc"),
        ACCEPT,
        None,
        token,
    )?;
    let mut pages = page;
    if let Some(links) = response.headers().get(LINK).and_then(|v| v.to_str().ok()) {
        for link in links.split(',') {
            if !(link.contains("rel=\"last\"") || link.contains("rel=\"next\"")) {
                continue;
            }
            if let Some((url, _)) = link.trim().split_once('>')
                && let Ok(url) = Url::parse(url.trim_start_matches('<'))
                && let Some(n) = url
                    .query_pairs()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<u32>().ok())
            {
                pages = pages.max(n);
            }
        }
    }
    let rows: Vec<Value> = read_json(response)?;
    let mut seen = HashSet::new();
    if rows.len() > usize::from(PAGE_SIZE)
        || rows.iter().any(|row| {
            row["base"]["repo"]["full_name"]
                .as_str()
                .is_none_or(|name| !name.eq_ignore_ascii_case(repo))
                || row["number"]
                    .as_u64()
                    .is_none_or(|n| n == 0 || !seen.insert(n))
                || !row["title"].is_string()
                || !row["head"]["ref"].is_string()
                || !row["base"]["ref"].is_string()
        })
    {
        return Err(invalid(
            "GitHub returned invalid pull requests for this repository.",
        ));
    }
    Ok(Page {
        rows,
        pages,
        total: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{serve, serve_raw};
    use serde_json::json;

    fn issue() -> Value {
        json!({"number": 19, "title": "Save", "body": "steps", "user": {"login":"ada"},
          "labels":[{"name":"needs triage"}],"state":"closed", "state_reason":"not_planned",
          "repository_url":"https://api.github.com/repos/acme/tools","updated_at":"2026-01-01"})
    }

    fn data(row: Value, total: u64) -> String {
        json!({"items":[row], "total_count":total, "incomplete_results":false}).to_string()
    }

    #[test]
    fn quoted_colons_are_literal_text_before_qualifiers_are_split() {
        let raw = r#""Error: permission denied" "repo:other/project" label:"area: UI""#;
        let query = Query::parse(Kind::Issue, raw).unwrap();
        assert_eq!(
            query.terms(),
            [
                r#""Error: permission denied""#,
                r#""repo:other/project""#,
                r#"label:"area: UI""#
            ]
        );
        let (page, reqs) = serve(vec![(200, data(issue(), 1))], |origin| {
            query.read_at(&format!("{origin}/repos/acme/tools"), 1, None)
        });
        page.unwrap();
        let url = Url::parse(&format!("https://api.github.com{}", reqs[0].target)).unwrap();
        assert_eq!(
            url.query_pairs().find(|(key, _)| key == "q").unwrap().1,
            format!("repo:acme/tools is:issue is:open {raw}")
        );
        for malformed in [
            r#""Error: permission denied"#,
            r#""Error":text"#,
            r#""Error: message" repo:other/project"#,
        ] {
            assert!(Query::parse(Kind::Issue, malformed).is_err());
        }
    }

    #[test]
    fn task_search_keeps_repo_and_kind_fixed_and_returns_issue_fields() {
        let query = Query::parse(
            Kind::Issue,
            r#"type:issue state:closed author:ada label:"needs triage" "save & load""#,
        )
        .unwrap();
        let (result, reqs) = serve(vec![(200, data(issue(), 1031))], |origin| {
            query.read_at(&format!("{origin}/repos/acme/tools"), 28, None)
        });
        let result = result.unwrap();
        assert_eq!(result.total, Some(1031));
        assert_eq!(result.pages, 28);
        assert_eq!(result.rows[0]["body"], "steps");
        assert_eq!(result.rows[0]["state_reason"], "not_planned");
        assert_eq!(result.rows[0]["labels"][0]["name"], "needs triage");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "GET");
        let url = Url::parse(&format!("https://api.github.com{}", reqs[0].target)).unwrap();
        assert_eq!(url.path(), "/search/issues");
        let query = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            query["q"],
            r#"repo:acme/tools is:issue is:closed author:ada label:"needs triage" "save & load""#
        );
        assert_eq!(query["page"], "28");
        assert_eq!(query["per_page"], "36");
    }

    #[test]
    fn pr_search_selects_one_kind_and_rejects_unknown_scope_and_incomplete_results() {
        let pr = Query::parse(
            Kind::PullRequest,
            "review-requested:@me draft:false base:main",
        )
        .unwrap();
        let mut hit = issue();
        hit["state"] = json!("open");
        hit["pull_request"] = json!({});
        let mut other = hit.clone();
        other["repository_url"] = json!("https://api.github.com/repos/acme/other");
        let (_, reqs) = serve(
            vec![
                (200, data(hit, 51)),
                (200, data(other, 1)),
                (200, data(issue(), 1)),
                (
                    200,
                    r#"{"items":[],"total_count":0,"incomplete_results":true}"#.into(),
                ),
            ],
            |origin| {
                let base = format!("{origin}/repos/acme/tools");
                assert_eq!(
                    pr.read_at(&base, 1, None).unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied
                );
                assert_eq!(pr.read_at(&base, 2, Some("fixture")).unwrap().pages, 2);
                for _ in 0..3 {
                    assert!(pr.read_at(&base, 1, Some("fixture")).is_err());
                }
            },
        );
        assert_eq!(reqs.len(), 4);
        assert!(reqs[0].target.contains("repo%3Aacme%2Ftools+is%3Apr+is%3Aopen+review-requested%3A%40me+draft%3Afalse+base%3Amain"));
        assert!(reqs[0].headers.contains("authorization: bearer fixture"));
    }

    #[test]
    fn task_queries_are_bounded_before_any_requests() {
        for raw in [
            "repo:elsewhere/other",
            "ORG:other",
            "user:other",
            "is:pr",
            "type:pr",
            "reviewed-by:b",
            "is:merged",
            "state:open is:closed",
            "bad\nquery",
            "save OR repo:acme/other",
            "(save OR other)",
            "save or",
            "label:",
            "label:\"unfinished",
            "foo\" OR repo:acme/other \"",
            "label:\"a\"b",
        ] {
            assert!(Query::parse(Kind::Issue, raw).is_err(), "{raw}");
        }
        assert!(Query::parse(Kind::PullRequest, "is:issue").is_err());
        assert!(Query::parse(Kind::Issue, &"a".repeat(1025)).is_err());
        assert!(Query::parse(Kind::Issue, &"a".repeat(257)).is_err());
        assert!(Query::parse(Kind::Issue, &format!("label:bug {}", "a".repeat(256))).is_ok());
        let (_, requests) = serve(vec![], |origin| {
            for page in [0, 29, u32::MAX] {
                assert!(
                    Query::open(Kind::Issue)
                        .read_at(&format!("{origin}/repos/acme/tools"), page, None)
                        .is_err()
                );
            }
        });
        assert!(requests.is_empty());
    }

    #[test]
    fn open_pr_pages_preserve_branch_names_and_never_follow_response_links() {
        let links = r#"<https://example.invalid/pulls?page=2>; rel="next", <https://example.invalid/pulls?per_page=36&page=12>; rel="last""#;
        let row = json!({"number":42,"title":"Save","base":{"repo":{"full_name":"acme/tools"},"ref":"trunk"},"head":{"ref":"feature/save"}});
        let (result, reqs) = serve_raw(
            vec![(
                200,
                vec![("Link".into(), links.into())],
                json!([row]).to_string().into_bytes(),
            )],
            |origin| {
                Query::open(Kind::PullRequest).read_at(
                    &format!("{origin}/repos/acme/tools"),
                    1,
                    None,
                )
            },
        );
        let page = result.unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0]
                .target
                .starts_with("/repos/acme/tools/pulls?state=open&per_page=36&page=1")
        );
        assert_eq!(page.pages, 12);
        assert_eq!(page.rows[0]["head"]["ref"], "feature/save");
        assert_eq!(page.total, None);
    }
    #[test]
    fn issue_search_rejects_rows_with_the_same_number_from_another_repository() {
        let query = Query::open(Kind::Issue);
        let (result, requests) = serve(vec![(200, data(issue(), 1))], |base| {
            query.read_at(&format!("{base}/repos/fork/tools"), 1, None)
        });
        assert!(result.is_err());
        assert_eq!(requests.len(), 1);
        let url = Url::parse(&format!("https://api.github.com{}", requests[0].target)).unwrap();
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "q" && v.starts_with("repo:fork/tools is:issue"))
        );
        let pr = Query::open(Kind::PullRequest);
        assert!(
            pr.read_issues(Path::new("missing"), 1, Remote::Upstream)
                .is_err()
        );
    }
}
