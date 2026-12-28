//! Work items share checkout-scoped credentials. Each kind retains its own pagination, count and errors.
pub mod tasks;

use super::{
    HttpFailure, PullAction, invalid, read_json, remote_repository, remote_slug, request, token,
};
use reqwest::{Method, Url};
use serde_json::{Value, json};
use std::{collections::HashSet, io, path::Path};
const ACCEPT: &str = "application/vnd.github+json";
pub enum Source<'a> {
    Origin,
    Upstream,
    Repository(&'a str),
}
pub enum Items<'a> {
    Source,
    Count {
        state: &'a str,
        query: Option<&'a str>,
    },
    List {
        state: &'a str,
        query: Option<&'a str>,
        page: u32,
        limit: u16,
    },
    Show {
        number: u64,
        kind: Option<&'a str>,
    },
}
impl Source<'_> {
    pub(super) fn resolve(self, path: &Path) -> io::Result<(String, &'static str)> {
        Ok(match self {
            Source::Origin => (remote_repository(path, "origin")?, "origin"),
            Source::Upstream => (remote_repository(path, "upstream")?, "upstream"),
            Source::Repository(s) => {
                if remote_slug(s) != Some(s) {
                    return Err(invalid("Expected an exact GitHub.com OWNER/REPO"));
                }
                (format!("https://api.github.com/repos/{s}"), "explicit")
            }
        })
    }
}
pub fn read(path: &Path, source: Source<'_>, items: Items<'_>) -> io::Result<Value> {
    let (base, source) = source.resolve(path)?;
    let credential = if matches!(items, Items::Source) {
        None
    } else {
        token(path)?
    };
    let mut v = read_at(&base, credential.as_deref(), items)?;
    v["sourceSelection"] = source.into();
    Ok(v)
}

fn scoped(row: &Value, repo: &str, kind: &str, number: Option<u64>) -> io::Result<()> {
    let canonical = format!("https://api.github.com/repos/{repo}");
    let observed = if row.get("pull_request").is_some_and(Value::is_object) {
        "pr"
    } else {
        "issue"
    };
    if row["repository_url"]
        .as_str()
        .is_none_or(|v| !v.eq_ignore_ascii_case(&canonical))
        || observed != kind
        || row["number"]
            .as_u64()
            .is_none_or(|n| n == 0 || number.is_some_and(|x| x != n))
    {
        return Err(invalid(
            "GitHub returned a different work item kind, repository, or number",
        ));
    }
    Ok(())
}
fn search_error(error: io::Error) -> io::Error {
    let status = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<HttpFailure>())
        // Without a sign-in it says how to get one.
        .filter(|failure| failure.0 == 422 || failure.2.is_none())
        .map(|failure| failure.0);
    match status {
        Some(422) => invalid(
            "GitHub did not accept this search (HTTP 422). Check its filters and parentheses, and that your account can read this repository.",
        ),
        Some(code @ (403 | 429)) => io::Error::new(
            error.kind(),
            format!(
                "GitHub refused this search (HTTP {code}). It allows 30 searches a minute for a signed-in account. Wait a minute, then retry. If it still fails, check the account’s access to this repository."
            ),
        ),
        _ => error,
    }
}

pub(super) fn search_rows(
    base: &str,
    repo: &str,
    kind: &str,
    filter: &str,
    page: u32,
    limit: u16,
    token: Option<&str>,
) -> io::Result<(Vec<Value>, u64)> {
    let (origin, _) = base.rsplit_once("/repos/").unwrap();
    let mut url = Url::parse(&format!("{origin}/search/issues")).map_err(io::Error::other)?;
    url.query_pairs_mut()
        .append_pair("q", &format!("repo:{repo} is:{kind}{filter}"))
        .append_pair("sort", "updated")
        .append_pair("order", "desc")
        .append_pair("per_page", &limit.to_string())
        .append_pair("page", &page.to_string());
    if filter.contains('(') {
        // The older search grammar ignores parentheses.
        url.query_pairs_mut().append_pair("advanced_search", "true");
    }
    let response =
        request(Method::GET, url.as_str(), "", ACCEPT, None, token).map_err(search_error)?;
    let mut data: Value = read_json(response)?;
    if data["incomplete_results"] != false {
        return Err(invalid(
            "GitHub ran out of time and returned incomplete search results. Try again or narrow the search.",
        ));
    }
    let count = data["total_count"]
        .as_u64()
        .ok_or_else(|| invalid("Missing GitHub work item count"))?;
    let rows = data["items"]
        .as_array_mut()
        .ok_or_else(|| invalid("Missing GitHub work item list"))?;
    if rows.len() > usize::from(limit) || rows.len() as u64 > count {
        return Err(invalid("Invalid GitHub work item page size"));
    }
    let mut seen = HashSet::new();
    for row in rows.iter() {
        scoped(row, repo, kind, None)?;
        if !row["updated_at"].is_string() || !seen.insert(row["number"].as_u64().unwrap()) {
            return Err(invalid("Missing work item update time or duplicate result"));
        }
    }
    Ok((std::mem::take(rows), count))
}

fn typed_page(
    base: &str,
    repo: &str,
    kind: &str,
    filter: &str,
    page: u32,
    limit: u16,
    token: Option<&str>,
) -> io::Result<Value> {
    let (rows, count) = search_rows(base, repo, kind, filter, page, limit, token)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(json!({"kind":kind,"number":row["number"],"title":row["title"],"state":row["state"],"url":row["html_url"],"updatedAt":row["updated_at"]}));
    }
    let next = if u64::from(page) * u64::from(limit) < count.min(1000) {
        Some(page + 1)
    } else {
        None
    };
    Ok(json!({"items":items,"count":count,"searchTruncated":count>1000,"nextPage":next}))
}
fn read_at(base: &str, token: Option<&str>, items: Items<'_>) -> io::Result<Value> {
    let repo = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?
        .1;
    if matches!(items, Items::Source) {
        return Ok(json!({"host":"github.com","repository":repo}));
    }
    if let Items::Show { number, kind } = items {
        if number == 0 || kind.is_some_and(|k| !matches!(k, "issue" | "pr")) {
            return Err(invalid(
                "Expected a positive work item number and issue or pr kind",
            ));
        }
        let issue: Value = read_json(request(
            Method::GET,
            base,
            &format!("/issues/{number}"),
            ACCEPT,
            None,
            token,
        )?)?;
        let kind = kind.unwrap_or_else(|| {
            if issue.get("pull_request").is_some_and(Value::is_object) {
                "pr"
            } else {
                "issue"
            }
        });
        scoped(&issue, repo, kind, Some(number))?;
        let item = if kind == "pr" {
            let pr = PullAction::Show(number).send(&format!("{base}/pulls"), token)?;
            if pr["base"]["repo"]["full_name"]
                .as_str()
                .is_none_or(|r| !r.eq_ignore_ascii_case(repo))
            {
                return Err(invalid(
                    "GitHub returned a pull request from another repository",
                ));
            }
            pr
        } else {
            issue
        };
        return Ok(json!({"repository":repo,"kind":kind,"item":item}));
    }
    let (state, query, page, limit, counts) = match items {
        Items::Count { state, query } => (state, query, 1, 1, true),
        Items::List {
            state,
            query,
            page,
            limit,
        } => (state, query, page, limit, false),
        _ => unreachable!(),
    };
    if page == 0 || !(1..=100).contains(&limit) || (u64::from(page) - 1) * u64::from(limit) >= 1000
    {
        return Err(invalid(
            "GitHub search pages must start within the first 1000 results per type",
        ));
    }
    let mut filter = match state {
        "all" => String::new(),
        "open" | "closed" => format!(" is:{state}"),
        _ => return Err(invalid("Expected open, closed or all")),
    };
    if let Some(q) = query {
        let q = q.trim();
        // Plain title words keep the repository and type qualifiers authoritative.
        if q.is_empty()
            || q.len() > 220
            || !q
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
            || q.split_whitespace().any(|term| {
                term.starts_with('-')
                    || matches!(term.to_ascii_uppercase().as_str(), "OR" | "AND" | "NOT")
            })
        {
            return Err(invalid(
                "Use plain title search terms, up to 220 bytes and without search qualifiers",
            ));
        }
        filter.push_str(&format!(" in:title {q}"));
    }
    let mut result = json!({"repository":repo,"pagePerType":page,"limitPerType":limit,"counts":{},"complete":true,"errors":{},"nextPages":{},"searchTruncated":{}});
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for kind in ["issue", "pr"] {
        match typed_page(base, repo, kind, &filter, page, limit, token) {
            Ok(data) => {
                result["counts"][kind] = data["count"].clone();
                result["nextPages"][kind] = data["nextPage"].clone();
                result["searchTruncated"][kind] = data["searchTruncated"].clone();
                rows.extend(data["items"].as_array().unwrap().iter().cloned());
            }
            Err(e) => {
                result["complete"] = false.into();
                result["counts"][kind] = Value::Null;
                let text = e.to_string();
                errors.push(format!("{kind}: {text}"));
                result["errors"][kind] = text.into();
            }
        }
    }
    if errors.len() == 2 {
        return Err(io::Error::other(errors.join("; ")));
    }
    if errors.is_empty() {
        result["counts"]["total"] = result["counts"]["issue"]
            .as_u64()
            .unwrap()
            .checked_add(result["counts"]["pr"].as_u64().unwrap())
            .ok_or_else(|| invalid("GitHub count overflow"))?
            .into();
    }
    if !counts {
        rows.sort_by(|a, b| {
            b["updatedAt"]
                .as_str()
                .cmp(&a["updatedAt"].as_str())
                .then_with(|| b["number"].as_u64().cmp(&a["number"].as_u64()))
        });
        result["items"] = rows.into();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    fn row(kind: &str, n: u64, repo: &str) -> Value {
        let mut v = json!({"number":n,"title":"qa","updated_at":format!("2026-01-{n:02}"),"state":"open","repository_url":format!("https://api.github.com/repos/{repo}")});
        if kind == "pr" {
            v["pull_request"] = json!({});
        }
        v
    }
    fn collection(total: u64, v: Value) -> (u16, String) {
        (
            200,
            json!({"total_count":total,"incomplete_results":false,"items":[v]}).to_string(),
        )
    }
    #[test]
    fn typed_pages_counts_failures_and_exact_repository_reads() {
        let steps = vec![
            collection(1001, row("issue", 1, "org/demo")),
            collection(3, row("pr", 2, "org/demo")),
        ];
        let (r, req) = serve(steps, |o| {
            read_at(
                &format!("{o}/repos/org/demo"),
                Some("test"),
                Items::List {
                    state: "open",
                    query: Some("rust bug"),
                    page: 1,
                    limit: 1,
                },
            )
        });
        let r = r.unwrap();
        assert_eq!(r["counts"]["total"], 1004);
        assert_eq!(r["items"][0]["kind"], "pr");
        assert_eq!(r["searchTruncated"]["issue"], true);
        assert!(
            req[0]
                .target
                .contains("repo%3Aorg%2Fdemo+is%3Aissue+is%3Aopen+in%3Atitle+rust+bug")
        );
        assert!(req[1].target.contains("is%3Apr"));
        let (r, _) = serve(
            vec![
                collection(1, row("issue", 1, "foreign/r")),
                collection(2, row("pr", 2, "org/demo")),
            ],
            |o| {
                read_at(
                    &format!("{o}/repos/org/demo"),
                    None,
                    Items::Count {
                        state: "closed",
                        query: None,
                    },
                )
            },
        );
        let r = r.unwrap();
        assert_eq!(r["complete"], false);
        assert!(r["errors"]["issue"].is_string());
        assert!(r["counts"]["issue"].is_null());
        assert!(r["counts"]["total"].is_null());
        let (r, req) = serve(
            vec![
                (200, row("pr", 3, "org/demo").to_string()),
                (
                    200,
                    json!({"number":3,"base":{"repo":{"full_name":"org/demo"}}}).to_string(),
                ),
            ],
            |o| {
                read_at(
                    &format!("{o}/repos/org/demo"),
                    None,
                    Items::Show {
                        number: 3,
                        kind: None,
                    },
                )
            },
        );
        assert_eq!(r.unwrap()["kind"], "pr");
        assert_eq!(req[1].target, "/repos/org/demo/pulls/3");
        let (r, req) = serve(vec![(200, row("issue", 3, "org/demo").to_string())], |o| {
            read_at(
                &format!("{o}/repos/org/demo"),
                None,
                Items::Show {
                    number: 3,
                    kind: Some("pr"),
                },
            )
        });
        assert!(r.is_err());
        assert_eq!(req.len(), 1);
        let (r, req) = serve(vec![], |o| {
            read_at(
                &format!("{o}/repos/org/demo"),
                None,
                Items::List {
                    state: "all",
                    query: Some("OR repo:foreign/repo"),
                    page: 1,
                    limit: 10,
                },
            )
        });
        assert!(r.is_err());
        assert!(req.is_empty());
    }
}
