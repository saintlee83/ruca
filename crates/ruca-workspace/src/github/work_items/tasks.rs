//! One repository and one kind per desktop Tasks list. The CLI's mixed lists retain
//! their separate plain-title search contract.

use super::{ACCEPT, Source, invalid, read_json, request, search_rows};
use crate::{
    accounts::Access,
    github::{access, issues::Remote},
};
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
    /// The account that read it, which is the one that may change an item from there.
    pub access: Option<Box<Access>>,
}

/// A read-only account check and its matching issue list. Both requests
/// use the same verified GitHub origin and the same credential.
pub struct OriginIssues(crate::github::instance::Selection);

impl OriginIssues {
    pub fn for_path(path: &Path) -> io::Result<Self> {
        Remote::Origin.selection(path).map(Self)
    }

    pub fn identity(&self) -> io::Result<Value> {
        use crate::github::lookup::{Lookup, lookup};
        lookup(&self.0.target.base, self.0.token.as_deref(), Lookup::Auth)
    }

    pub fn first_page(&self) -> io::Result<Vec<Value>> {
        let issues = Query::open(Kind::Issue);
        Ok(issues
            .read_at(&self.0.target.base, 1, self.0.token.as_deref())?
            .rows)
    }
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

    /// Send qualifiers, phrases, AND, OR, NOT and groups as typed. A joined query
    /// becomes one group, so no part of it can leave this repository or kind.
    pub fn parse(kind: Kind, raw: &str) -> io::Result<Self> {
        if raw.len() > 1024 || raw.chars().any(char::is_control) {
            return Err(invalid(
                "Use up to 1024 bytes of single-line GitHub search text.",
            ));
        }
        let mut items: Vec<String> = vec![];
        let mut item = String::new();
        let mut joined = false;
        // The start, an opening parenthesis and an operator all need a term next.
        let mut open = true;
        let (mut depth, mut operators, mut authors, mut text_len) = (0, 0, 0, 0);
        for word in words(raw)? {
            let mut term = word;
            match term.as_str() {
                "(" => {
                    depth += 1;
                    open = true;
                }
                ")" => {
                    if open || depth == 0 {
                        return Err(invalid(UNFINISHED));
                    }
                    depth -= 1;
                }
                _ if is_operator(&term) => {
                    operators += 1;
                    if !term.eq_ignore_ascii_case("NOT") {
                        if open {
                            return Err(invalid(UNFINISHED));
                        }
                        if depth == 0 {
                            joined = true;
                            items.push(term);
                            open = true;
                            continue;
                        }
                    }
                    open = true;
                }
                _ => {
                    if term.starts_with('"') || !term.contains(':') {
                        if !valid_value(&term) {
                            return Err(invalid(QUOTES));
                        }
                        text_len += term.chars().count() + usize::from(text_len > 0);
                    } else {
                        term = qualifier(kind, &term)?;
                    }
                    if term == "state:all" && !(depth == 0 && item.is_empty()) {
                        return Err(invalid(ALL_STATES));
                    }
                    authors += usize::from(depth == 0 && term.starts_with("author:"));
                    open = false;
                }
            }
            if !item.is_empty() && !item.ends_with('(') && term != ")" {
                item.push(' ');
            }
            item.push_str(&term);
            if depth == 0 && !open {
                items.push(std::mem::take(&mut item));
            }
        }
        if depth > 0 || open && !items.is_empty() || !item.is_empty() {
            return Err(invalid(UNFINISHED));
        }
        if text_len > 256 {
            return Err(invalid(
                "GitHub search text is limited to 256 characters, excluding qualifiers.",
            ));
        }
        // Repeated authors are joined with OR when the search is sent.
        if !joined {
            operators += authors.max(1) - 1;
        }
        if operators > 5 {
            return Err(invalid(
                "GitHub allows five AND, OR or NOT operators in one search, counting one for each extra author. Remove some.",
            ));
        }
        // A state or kind that applies to the whole search is not one of its choices.
        let mut state = None;
        let mut rest = vec![];
        let mut items = items.into_iter().peekable();
        while let Some(item) = items.next() {
            let whole = if joined {
                rest.is_empty() && items.peek().is_some_and(|next| !is_operator(next))
            } else {
                true
            };
            if whole && matches!(item.as_str(), "is:issue" | "is:pr") {
                continue;
            }
            if whole && is_state(&item) {
                if state.replace(item).is_some() {
                    return Err(invalid("Choose just one GitHub state."));
                }
            } else if item == "state:all" {
                return Err(invalid(ALL_STATES));
            } else if joined || !rest.contains(&item) {
                rest.push(item);
            }
        }
        if joined {
            rest = vec![format!("({})", rest.join(" "))];
        }
        if let Some(state) = state
            && (state != "is:open" || rest.iter().any(|term| has_state(term)))
        {
            rest.insert(0, state);
        }
        Ok(Self { kind, terms: rest })
    }

    /// What follows the repository and kind in the search. Lists show open items
    /// unless the query names a state.
    pub(in crate::github) fn filter(&self, signed_in: bool) -> io::Result<String> {
        if !signed_in
            && self.terms.iter().any(|term| {
                words(term).is_ok_and(|words| {
                    let me = |word: &String| word.to_ascii_lowercase().ends_with(":@me");
                    words.iter().any(me)
                })
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub needs a signed-in account for @me filters.",
            ));
        }
        let mut filter = if self.terms.iter().any(|term| has_state(term)) {
            String::new()
        } else {
            " is:open".to_owned()
        };
        // GitHub reads repeated authors as AND, which no item can match.
        let author = |term: &&String| term.starts_with("author:");
        let authors: Vec<_> = self.terms.iter().filter(author).cloned().collect();
        for term in self.terms.iter().filter(|term| *term != "state:all") {
            if authors.len() < 2 || !author(&term) {
                filter.push(' ');
                filter.push_str(term);
            }
        }
        if authors.len() > 1 {
            filter.push_str(&format!(" ({})", authors.join(" OR ")));
        }
        Ok(filter)
    }

    pub fn read(&self, path: &Path, page: u32) -> io::Result<Page> {
        let (base, _) = Source::Origin.resolve(path)?;
        let access = access(path)?;
        Ok(Page {
            access: Some(Box::new(access.clone())),
            ..self.read_at(&base, page, access.token.as_deref())?
        })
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
        let result = Page {
            access: Some(Box::new(access(path)?)),
            ..self.read_at(&selection.target.base, page, selection.token.as_deref())?
        };
        if remote.selection(path)? != selection {
            return Err(invalid(
                "The selected GitHub repository or account changed. Refresh the Tasks list.",
            ));
        }
        Ok((selection.target.slug, result))
    }

    pub(in crate::github) fn read_at(
        &self,
        base: &str,
        page: u32,
        token: Option<&str>,
    ) -> io::Result<Page> {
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
        let filter = self.filter(token.is_some())?;
        let kind = if self.kind == Kind::Issue {
            "issue"
        } else {
            "pr"
        };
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
            access: None,
        })
    }
}

const UNFINISHED: &str = "Close each parenthesis and put a term on both sides of AND and OR and after NOT. Quote these words to search for them as text.";
const QUOTES: &str = "Put a whole phrase or value in quotes, as in label:\"help wanted\".";
const ESCAPES: &str = "Use a backslash only in quotes, before a quote or another backslash.";
const ALL_STATES: &str =
    "Put state:all before the rest of the search, outside AND, OR, NOT and parentheses.";

pub fn is_operator(word: &str) -> bool {
    ["AND", "OR", "NOT"]
        .iter()
        .any(|operator| word.eq_ignore_ascii_case(operator))
}

fn is_state(word: &str) -> bool {
    matches!(
        word.strip_prefix('-').unwrap_or(word),
        "is:open" | "is:closed" | "is:merged" | "state:all"
    )
}

fn has_state(term: &str) -> bool {
    words(term).is_ok_and(|words| words.iter().any(|word| is_state(word)))
}

/// Whitespace and parentheses separate words except inside a quoted phrase.
fn words(raw: &str) -> io::Result<Vec<String>> {
    let mut words = vec![];
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let next = chars.next().filter(|c| quoted && matches!(c, '"' | '\\'));
            word.push(c);
            word.push(next.ok_or_else(|| invalid(ESCAPES))?);
            continue;
        }
        if c == '"' {
            quoted = !quoted;
        }
        if quoted || !(c.is_whitespace() || matches!(c, '(' | ')')) {
            word.push(c);
            continue;
        }
        if c == '(' && !word.is_empty() {
            return Err(invalid(
                "Put a space before a parenthesis, or quote text that contains one.",
            ));
        }
        if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if !c.is_whitespace() {
            words.push(c.into());
        }
    }
    if quoted {
        return Err(invalid("Close the quoted search phrase."));
    }
    if !word.is_empty() {
        words.push(word);
    }
    Ok(words)
}

/// Use one spelling for the states and kinds this list reads itself. GitHub
/// interprets every other qualifier.
fn qualifier(list: Kind, word: &str) -> io::Result<String> {
    // Only the first colon separates the qualifier from its value.
    let (key, value) = word.split_once(':').unwrap_or((word, ""));
    if key.contains('"') || !valid_value(value) {
        return Err(invalid(QUOTES));
    }
    let key = key.to_ascii_lowercase();
    let (minus, key) = match key.strip_prefix('-') {
        Some(key) => ("-", key),
        None => ("", key.as_str()),
    };
    let lower = value.to_ascii_lowercase();
    let pr = list == Kind::PullRequest;
    let term = match (key, lower.as_str()) {
        ("repo" | "org" | "user", _) => {
            return Err(invalid(
                "This search stays in the repositories shown. Remove repo:, org: or user:, and use Choose projects to search other registered projects.",
            ));
        }
        ("type" | "is", "issue") if pr => {
            return Err(invalid(
                "This list shows PRs. Choose Issues, then search again.",
            ));
        }
        ("type" | "is", "pr" | "pull-request")
        | ("is" | "state", "merged")
        | ("is", "draft")
        | ("draft" | "review-requested" | "reviewed-by" | "base" | "head", _)
            if !pr =>
        {
            return Err(invalid(format!(
                "{word} applies to PRs. Choose PRs, then search again."
            )));
        }
        ("type" | "is", "issue") => "is:issue".into(),
        ("type" | "is", "pr" | "pull-request") => "is:pr".into(),
        ("is" | "state", "all") if minus.is_empty() => "state:all".into(),
        ("is" | "state", "open" | "closed" | "merged") => format!("is:{lower}"),
        ("is", "draft") => "draft:true".into(),
        ("is" | "state" | "draft" | "in", _) => format!("{key}:{lower}"),
        _ => format!("{key}:{value}"),
    };
    Ok(format!("{minus}{term}"))
}

fn valid_value(word: &str) -> bool {
    plain(word).is_some()
}

/// What a value says without its quotes, or nothing if it is not one whole value.
fn plain(value: &str) -> Option<String> {
    let Some(phrase) = value.strip_prefix('"') else {
        return (!value.is_empty() && !value.contains('"')).then(|| value.to_owned());
    };
    let (mut text, mut chars) = (String::new(), phrase.chars());
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => text.push(chars.next()?),
            c => text.push(c),
        }
    }
    (chars.next().is_none() && !text.trim().is_empty()).then_some(text)
}

/// The name that a `term` such as `label:"help wanted"` asks for with `key`.
pub fn named(term: &str, key: &str) -> Option<String> {
    plain(term.strip_prefix(key)?.strip_prefix(':')?)
}

/// The term that asks for `name` with `key`. GitHub reads other signs than these only in quotes.
pub fn term(key: &str, name: &str) -> String {
    let simple = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && (name.bytes())
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'));
    if simple || name == "@me" && key != "label" {
        return format!("{key}:{name}");
    }
    let name = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{key}:\"{name}\"")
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
        access: None,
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
    fn a_name_is_written_so_that_it_stays_one_value_and_is_read_back_whole() {
        for (name, written) in [
            ("good-first_issue", "label:good-first_issue"),
            ("help wanted", r#"label:"help wanted""#),
            ("area: UI (web)", r#"label:"area: UI (web)""#),
            ("일반", r#"label:"일반""#),
            ("@me", r#"label:"@me""#),
            (r#"say "hi" repo:a/b"#, r#"label:"say \"hi\" repo:a/b""#),
            (r"tail\", r#"label:"tail\\""#),
        ] {
            let term = term("label", name);
            assert_eq!(term, written);
            let raw = format!("{term} save");
            let query = Query::parse(Kind::Issue, &raw).unwrap();
            assert_eq!(query.terms(), [term.as_str(), "save"]);
            assert_eq!(named(&term, "label").as_deref(), Some(name));
        }
        assert_eq!(term("author", "@me"), "author:@me");
        assert_eq!(term("author", "app/robot"), "author:app/robot");
        assert_eq!(named("-label:bug", "label"), None);
        for raw in [r"a\b", r#""a\"#, r#"label:"a\n""#, r#"label:"a\" repo:x/y"#] {
            assert!(Query::parse(Kind::Issue, raw).is_err(), "{raw}");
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
            "(save OR -repo:acme/other)",
            "NOT user:other",
            "save or",
            "OR save",
            "save AND OR other",
            "save NOT",
            "()",
            "(save OR other",
            "save) OR other",
            "crash()",
            "(state:all save) OR other",
            "save OR state:all",
            "a OR b OR c OR d OR e OR f OR g",
            "author:a author:b author:c author:d author:e author:f author:g",
            "(is:pr OR save)",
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
    fn grouped_searches_are_sent_as_typed_inside_one_repository_and_kind() {
        let sent = |kind, raw: &str| {
            let query = Query::parse(kind, raw).unwrap();
            // The pills of the desktop join these terms and submit them again.
            assert_eq!(Query::parse(kind, &query.terms().join(" ")).unwrap(), query);
            query.filter(true).unwrap()
        };
        for (raw, filter) in [
            ("crash OR hang", " is:open (crash OR hang)"),
            ("is:closed crash or hang", " is:closed (crash or hang)"),
            (
                "label:bug (crash OR (hang AND NOT slow))",
                " is:open label:bug (crash OR (hang AND NOT slow))",
            ),
            ("crash NOT hang", " is:open crash NOT hang"),
            (
                "(is:open label:bug) OR (is:closed author:ada)",
                " ((is:open label:bug) OR (is:closed author:ada))",
            ),
            ("is:open (is:closed OR x)", " is:open (is:closed OR x)"),
            ("state:all crash OR hang", " (crash OR hang)"),
            ("-is:closed", " -is:closed"),
            (
                r#""(a OR b)" "is:closed""#,
                r#" is:open "(a OR b)" "is:closed""#,
            ),
            (
                "-author:ada No:assignee created:>=2026-01-02T03:04:05Z sort:created-asc",
                " is:open -author:ada no:assignee created:>=2026-01-02T03:04:05Z sort:created-asc",
            ),
            (
                "author:ada crash author:lin",
                " is:open crash (author:ada OR author:lin)",
            ),
        ] {
            assert_eq!(sent(Kind::Issue, raw), filter, "{raw}");
        }
        assert_eq!(
            sent(Kind::PullRequest, "is:pr is:merged base:main OR head:next"),
            " is:merged (base:main OR head:next)"
        );
        let quoted = Query::parse(Kind::Issue, r#"("use author:@me here" OR x)"#).unwrap();
        assert!(quoted.filter(false).is_ok());
        let grouped = Query::parse(Kind::Issue, "(author:@me OR label:bug)").unwrap();
        let (result, reqs) = serve(vec![(200, data(issue(), 1))], |origin| {
            let base = format!("{origin}/repos/acme/tools");
            assert_eq!(
                grouped.read_at(&base, 1, None).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            grouped.read_at(&base, 1, Some("fixture"))
        });
        result.unwrap();
        assert_eq!(reqs.len(), 1);
        let url = Url::parse(&format!("https://api.github.com{}", reqs[0].target)).unwrap();
        let query = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            query["q"],
            "repo:acme/tools is:issue is:open (author:@me OR label:bug)"
        );
        assert_eq!(query["advanced_search"], "true");
    }

    #[test]
    fn refused_searches_say_what_to_do() {
        let query = Query::parse(Kind::Issue, "created:soon").unwrap();
        let (_, reqs) = serve(
            [422, 403, 429, 500, 403]
                .map(|code| (code, "{}".into()))
                .into(),
            |origin| {
                let token = Some("fixture");
                for (needle, kind, token) in [
                    ("Check its filters", io::ErrorKind::InvalidInput, token),
                    ("Wait a minute", io::ErrorKind::PermissionDenied, token),
                    ("Wait a minute", io::ErrorKind::Other, token),
                    ("HTTP 500", io::ErrorKind::Other, token),
                    ("need a sign-in", io::ErrorKind::PermissionDenied, None),
                ] {
                    let error = query
                        .read_at(&format!("{origin}/repos/acme/tools"), 1, token)
                        .unwrap_err();
                    assert!(error.to_string().contains(needle), "{error}");
                    assert_eq!(error.kind(), kind);
                }
            },
        );
        assert_eq!(reqs.len(), 5);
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
