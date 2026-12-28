//! Repository and account metadata, branch-specific pulls and commit-pinned PR file contents.
use super::{
    PullAction, check_commit, invalid, needed, read_json, remote_slug, repository_url, request,
    token, upstream_url,
};
use reqwest::{Method, Url};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::Path,
};
const ACCEPT: &str = "application/vnd.github+json";
pub mod field_options;
pub enum Lookup<'a> {
    Auth,
    Labels {
        page: u32,
        limit: u16,
    },
    Assignees {
        page: u32,
        limit: u16,
    },
    Rate,
    Branch {
        branch: &'a str,
        owner: Option<&'a str>,
        page: u32,
        limit: u16,
    },
    File {
        number: u64,
        path: &'a str,
        commit: Option<&'a str>,
    },
}
pub fn run(path: &Path, action: Lookup<'_>) -> io::Result<Value> {
    if matches!(action, Lookup::Rate) {
        // Use the selected account's matched origin, including the Enterprise API prefix.
        let (target, token) = super::instance::Target::select(path)?;
        return lookup(&target.base, token.as_deref(), action);
    }
    lookup(&repository_url(path)?, token(path)?.as_deref(), action)
}

/// The pull requests from `branch` of origin as [`Lookup::Branch`] has them, those in upstream
/// before those in origin itself. And if only one of the two could be read, which, and why.
pub fn of_branch(path: &Path, branch: &str) -> io::Result<(Value, Option<String>)> {
    let (origin, upstream) = (repository_url(path)?, upstream_url(path));
    of_branch_at(&origin, upstream, token(path)?.as_deref(), branch)
}

fn of_branch_at(
    origin: &str,
    upstream: io::Result<Option<String>>,
    token: Option<&str>,
    branch: &str,
) -> io::Result<(Value, Option<String>)> {
    let fork = origin.rsplit_once("/repos/").map_or("", |(_, name)| name);
    let ask = |base: &str| {
        let action = Lookup::Branch {
            branch,
            owner: fork.split('/').next(),
            page: 1,
            limit: 100,
        };
        lookup(base, token, action)
    };
    let there = upstream.and_then(|base| base.map(|base| ask(&base)).transpose());
    let own = ask(origin);
    let mut there = match there {
        Ok(None) => return Ok((own?, None)),
        Ok(Some(there)) => there,
        Err(error) => {
            return Ok((own?, Some(format!("Only origin was searched. {error}"))));
        }
    };
    let take = |page: &mut Value| match page["items"].take() {
        Value::Array(rows) => rows,
        _ => vec![],
    };
    let mut rows = take(&mut there);
    // GitHub only asks for the owner, who can have both the original and a fork of it.
    rows.retain(|row| {
        let head = row["head"]["repo"]["full_name"].as_str();
        head.is_some_and(|head| head.eq_ignore_ascii_case(fork))
    });
    let (mut own, unread) = match own {
        Ok(own) => (own, None),
        // What was found in upstream does not depend on origin.
        Err(error) if !rows.is_empty() => (
            json!({}),
            Some(format!("Only upstream was searched. {error}")),
        ),
        Err(error) => return Err(error),
    };
    rows.append(&mut take(&mut own));
    let more = [there, own]
        .into_iter()
        .map(|mut page| page["nextPage"].take());
    let more = more.into_iter().find(Value::is_number);
    Ok((json!({"items":rows,"nextPage":more}), unread))
}

fn page(suffix: &str, base: &str, token: Option<&str>, page: u32, limit: u16) -> io::Result<Value> {
    if page == 0 || !(1..=100).contains(&limit) {
        return Err(invalid("Expected a positive page and 1 to 100 results"));
    }
    let delim = if suffix.contains('?') { '&' } else { '?' };
    let path = format!("{suffix}{delim}per_page={limit}&page={page}");
    let res = request(Method::GET, base, &path, ACCEPT, None, token)?;
    let (items, more) = page_rows(res, limit)?;
    Ok(json!({"items":items,"nextPage":if more{page.checked_add(1)}else{None}}))
}
pub(super) fn page_rows(
    res: reqwest::blocking::Response,
    limit: u16,
) -> io::Result<(Vec<Value>, bool)> {
    if !res.status().is_success() {
        return Err(io::Error::other(format!(
            "GitHub returned HTTP {}",
            res.status().as_u16()
        )));
    }
    let more = res
        .headers()
        .get(reqwest::header::LINK)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|l| l.contains("rel=\"next\"")));
    let items: Vec<Value> = read_json(res)?;
    if items.len() > usize::from(limit) {
        return Err(invalid("Invalid GitHub page length"));
    }
    Ok((items, more))
}
pub(super) fn lookup(base: &str, token: Option<&str>, action: Lookup<'_>) -> io::Result<Value> {
    let (origin, repo) = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?;
    match action {
        Lookup::Auth => {
            if token.is_none() {
                return Err(needed("check the account"));
            }
            let v: Value = read_json(request(Method::GET, origin, "/user", ACCEPT, None, token)?)?;
            if v["id"].as_u64().is_none_or(|n| n == 0)
                || v["login"].as_str().is_none_or(str::is_empty)
            {
                return Err(invalid("GitHub did not identify the authenticated user"));
            }
            Ok(json!({"authenticated":true,"id":v["id"],"login":v["login"],"repository":repo}))
        }
        Lookup::Rate => {
            let v: Value = read_json(request(
                Method::GET,
                origin,
                "/rate_limit",
                ACCEPT,
                None,
                token,
            )?)?;
            if !v["resources"]["core"]["remaining"].is_number() {
                return Err(invalid("Missing GitHub core rate limit"));
            }
            Ok(v)
        }
        Lookup::Labels { page: p, limit } => page("/labels", base, token, p, limit),
        Lookup::Assignees { page: p, limit } => page("/assignees", base, token, p, limit),
        Lookup::Branch {
            branch,
            owner,
            page: p,
            limit,
        } => {
            let owner = owner.unwrap_or_else(|| repo.split('/').next().unwrap_or(""));
            if owner.is_empty()
                || owner.len() > 100
                || !owner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || branch.is_empty()
                || branch.len() > 1024
                || branch.chars().any(|c| c.is_control() || c.is_whitespace())
                || branch.contains(':')
            {
                return Err(invalid("Expected a GitHub owner and branch name"));
            }
            let mut query = Url::parse(base).map_err(io::Error::other)?;
            query
                .query_pairs_mut()
                .append_pair("state", "all")
                .append_pair("head", &format!("{owner}:{branch}"));
            let selector = format!("/pulls?{}", query.query().unwrap());
            let result = page(&selector, base, token, p, limit)?;
            for row in result["items"].as_array().unwrap() {
                if row["base"]["repo"]["full_name"]
                    .as_str()
                    .is_none_or(|s| !s.eq_ignore_ascii_case(repo))
                    || row["head"]["ref"] != branch
                    || row["head"]["label"]
                        .as_str()
                        .and_then(|s| s.split_once(':'))
                        .is_none_or(|(o, b)| !o.eq_ignore_ascii_case(owner) || b != branch)
                {
                    return Err(invalid(
                        "GitHub returned a pull request outside the selected branch",
                    ));
                }
            }
            Ok(result)
        }
        Lookup::File {
            number,
            path,
            commit,
        } => pr_file(base, number, path, commit, token),
    }
}

fn safe_path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4096
        && !s.chars().any(char::is_control)
        && !s.split('/').any(|p| matches!(p, "" | "." | ".."))
}
fn raw(base: &str, file: &str, sha: &str, token: Option<&str>) -> io::Result<(String, bool, bool)> {
    if !safe_path(file) {
        return Err(invalid("Invalid GitHub file path"));
    }
    let mut url = Url::parse(&format!("{base}/contents")).map_err(io::Error::other)?;
    url.path_segments_mut()
        .map_err(|_| invalid("Invalid content endpoint"))?
        .extend(file.split('/'));
    url.query_pairs_mut().append_pair("ref", sha);
    let mut bytes = Vec::new();
    const LIMIT: u64 = 8 * 1024 * 1024;
    request(
        Method::GET,
        url.as_str(),
        "",
        "application/vnd.github.raw+json",
        None,
        token,
    )?
    .take(LIMIT + 1)
    .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Ok((String::new(), false, true));
    }
    let data = if bytes.contains(&0) {
        None
    } else {
        String::from_utf8(bytes).ok()
    };
    Ok(match data {
        Some(s) => (s, false, false),
        None => (String::new(), true, false),
    })
}

fn pr_file(
    base: &str,
    number: u64,
    path: &str,
    expected: Option<&str>,
    token: Option<&str>,
) -> io::Result<Value> {
    if !safe_path(path) {
        return Err(invalid("Expected a relative changed file path"));
    }
    let pull = || PullAction::Show(number).send(&format!("{base}/pulls"), token);
    let pr = pull()?;
    let head = pr["head"]["sha"].as_str().unwrap_or("");
    let old = pr["base"]["sha"].as_str().unwrap_or("");
    check_commit(head)?;
    check_commit(old)?;
    if expected.is_some_and(|s| !s.eq_ignore_ascii_case(head)) {
        return Err(invalid("PR head differs from the expected commit"));
    }
    let count = pr["changed_files"]
        .as_u64()
        .filter(|n| *n <= 3000)
        .ok_or_else(|| invalid("Missing file count or more than 3000 changed files"))?;
    let (origin, repo) = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?;
    if pr["base"]["repo"]["full_name"]
        .as_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case(repo))
    {
        return Err(invalid("GitHub returned a different base repository"));
    }
    let mut selected = None;
    for index in 1..=count.div_ceil(100) {
        let rows: Vec<Value> = read_json(request(
            Method::GET,
            base,
            &format!("/pulls/{number}/files?per_page=100&page={index}"),
            ACCEPT,
            None,
            token,
        )?)?;
        if rows.len() as u64 != (count - 100 * (index - 1)).min(100) {
            return Err(invalid("PR files changed during lookup"));
        }
        if let Some(row) = rows.into_iter().find(|row| row["filename"] == path) {
            selected = Some(row);
            break;
        }
    }
    let row = selected.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Path is absent from the selected PR changes",
        )
    })?;
    let status = row["status"].as_str().unwrap_or("");
    if !matches!(
        status,
        "modified" | "added" | "removed" | "renamed" | "copied" | "changed" | "unchanged"
    ) {
        return Err(invalid("Unknown PR file status"));
    }
    let old_path = if matches!(status, "renamed" | "copied") {
        row["previous_filename"]
            .as_str()
            .ok_or_else(|| invalid("Missing original path for renamed or copied file"))?
    } else {
        path
    };
    let original = if status == "added" {
        Default::default()
    } else {
        raw(base, old_path, old, token)?
    };
    // Use the API-provided fork identity but rebuild the URL on the same pinned API origin.
    let modified = if status == "removed" {
        Default::default()
    } else {
        let head_repo = match &pr["head"]["repo"] {
            Value::Null => repo,
            value => value["full_name"]
                .as_str()
                .ok_or_else(|| invalid("Missing head repository identity"))?,
        };
        if remote_slug(head_repo) != Some(head_repo) {
            return Err(invalid("Invalid GitHub head repository"));
        }
        raw(&format!("{origin}/repos/{head_repo}"), path, head, token)?
    };
    let after = pull()?;
    if after["head"]["sha"] != head || after["base"]["sha"] != old {
        return Err(invalid("Pull request changed during file lookup"));
    }
    Ok(
        json!({"number":number,"path":path,"oldPath":old_path,"status":status,"baseSha":old,"headSha":head,"original":original.0,"originalIsBinary":original.1,"originalTooLarge":original.2,"modified":modified.0,"modifiedIsBinary":modified.1,"modifiedTooLarge":modified.2}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    #[test]
    fn account_identity_is_verified_and_private_profile_fields_are_omitted() {
        let (r, req) = serve(
            vec![(
                200,
                json!({"id":3,"login":"qa","email":"hidden@example.test"}).to_string(),
            )],
            |s| lookup(&format!("{s}/repos/o/r"), Some("test"), Lookup::Auth),
        );
        assert_eq!(
            r.unwrap(),
            json!({"authenticated":true,"id":3,"login":"qa","repository":"o/r"})
        );
        assert_eq!(req[0].target, "/user");
        assert!(req[0].headers.contains("authorization: bearer test"));
        let (r, req) = serve(vec![], |s| {
            lookup(&format!("{s}/repos/o/r"), None, Lookup::Auth)
        });
        assert!(r.is_err());
        assert!(req.is_empty());
    }
    #[test]
    fn renamed_fork_file_uses_pinned_shas_and_encoded_paths() {
        let head = "1111111111111111111111111111111111111111";
        let old = "2222222222222222222222222222222222222222";
        let pr = json!({"number":2,"changed_files":1,"head":{"sha":head,"repo":{"full_name":"fork/b"}},"base":{"sha":old,"repo":{"full_name":"a/b"}}});
        let file =
            json!([{"filename":"src/new #%.rs","status":"renamed","previous_filename":"old?.rs"}]);
        let steps = [
            pr.to_string(),
            file.to_string(),
            "original".into(),
            "binary\0data".into(),
            pr.to_string(),
        ]
        .map(|s| (200, s))
        .into();
        let (result, req) = serve(steps, |s| {
            lookup(
                &format!("{s}/repos/a/b"),
                Some("local"),
                Lookup::File {
                    number: 2,
                    path: "src/new #%.rs",
                    commit: Some(head),
                },
            )
        });
        let v = result.unwrap();
        assert_eq!(v["original"], "original");
        assert_eq!(v["modifiedIsBinary"], true);
        assert_eq!(
            req[2].target,
            format!("/repos/a/b/contents/old%3F.rs?ref={old}")
        );
        assert_eq!(
            req[3].target,
            format!("/repos/fork/b/contents/src/new%20%23%25.rs?ref={head}")
        );
        let (result, req) = serve(vec![(200, pr.to_string())], |s| {
            lookup(
                &format!("{s}/repos/a/b"),
                Some("local"),
                Lookup::File {
                    number: 2,
                    path: "f",
                    commit: Some(old),
                },
            )
        });
        assert!(result.is_err());
        assert_eq!(req.len(), 1);
    }
    #[test]
    fn quota_keeps_the_selected_enterprise_api_prefix() {
        use crate::github::instance::Target;
        let account =
            serde_json::from_value(json!({"githubHost":"ghe.example:8443","tokenEnv":"TEST_GHE"}))
                .unwrap();
        let target = Target::from_origin("git@ghe.example:org/repo.git", Some(&account)).unwrap();
        assert!(Target::from_origin("git@github.com:org/repo.git", Some(&account)).is_err());
        let (reply, req) = serve(
            vec![(
                200,
                json!({"resources":{"core":{"limit":200,"remaining":19}}}).to_string(),
            )],
            |origin| {
                let base = target.base.replacen(&target.web, origin, 1);
                lookup(&base, Some("fixture"), Lookup::Rate)
            },
        );
        assert_eq!(reply.unwrap()["resources"]["core"]["remaining"], 19);
        assert_eq!(req[0].target, "/api/v3/rate_limit");
        assert!(
            req[0]
                .headers
                .to_lowercase()
                .contains("authorization: bearer fixture")
        );
    }

    #[test]
    fn a_forks_branch_is_looked_for_in_the_original_first_and_only_as_the_forks() {
        let row = |number: u64, head: &str, base: &str| {
            json!({"number":number,"head":{"label":"team:fix","ref":"fix","repo":{"full_name":head}},
                "base":{"repo":{"full_name":base}}})
        };
        let own = || {
            (
                200,
                json!([row(3, "team/app-fork", "team/app-fork")]).to_string(),
            )
        };
        let there = json!([
            row(8, "team/app", "team/app"),
            row(7, "Team/App-Fork", "team/app")
        ]);
        let ask = |steps, original: fn(&str) -> io::Result<Option<String>>| {
            let (found, requests) = serve(steps, |server| {
                let origin = format!("{server}/repos/team/app-fork");
                of_branch_at(&origin, original(server), None, "fix").unwrap()
            });
            let rows = found.0["items"].as_array().unwrap().iter();
            let numbers: Vec<_> = rows.map(|row| row["number"].as_u64().unwrap()).collect();
            let targets: Vec<_> = requests.into_iter().map(|r| r.target).collect();
            (numbers, found.1, targets)
        };
        let upstream = |server: &str| Ok(Some(format!("{server}/repos/team/app")));
        let query = "pulls?state=all&head=team%3Afix&per_page=100&page=1";
        let (numbers, unread, targets) = ask(vec![(200, there.to_string()), own()], upstream);
        assert_eq!((numbers, unread), (vec![7, 3], None));
        assert_eq!(
            targets,
            [
                format!("/repos/team/app/{query}"),
                format!("/repos/team/app-fork/{query}")
            ]
        );
        // One that cannot be read is told and origin is asked all the same.
        let (numbers, unread, _) = ask(vec![(404, "{}".into()), own()], upstream);
        assert_eq!(numbers, [3]);
        assert!(unread.unwrap().contains("404"));
        // Nor does one that was found there need origin.
        let (numbers, unread, _) =
            ask(vec![(200, there.to_string()), (404, "{}".into())], upstream);
        assert_eq!(numbers, [7]);
        assert!(unread.unwrap().starts_with("Only upstream was searched. "));
        let (found, _) = serve(vec![(200, "[]".into()), (404, "{}".into())], |server| {
            let origin = format!("{server}/repos/team/app-fork");
            of_branch_at(&origin, upstream(server), None, "fix")
        });
        assert!(found.is_err());
        let (_, unread, targets) = ask(vec![own()], |_| Ok(None));
        assert_eq!((unread, targets.len()), (None, 1));
        let (_, unread, targets) = ask(vec![own()], |_| Err(invalid("Not on GitHub.")));
        assert_eq!(
            (unread.as_deref(), targets.len()),
            (Some("Only origin was searched. Not on GitHub."), 1)
        );
    }

    #[test]
    fn branch_filters_cannot_escape_selected_repository_and_quota_uses_root() {
        let row = json!({"head":{"label":"fork_corp:feat/a","ref":"feat/a"},"base":{"repo":{"full_name":"a/b"}}});
        let steps = vec![
            (200, json!([row]).to_string()),
            (
                200,
                json!({"resources":{"core":{"remaining":1}}}).to_string(),
            ),
        ];
        let (r, req) = serve(steps, |s| {
            let base = format!("{s}/repos/a/b");
            let p = lookup(
                &base,
                None,
                Lookup::Branch {
                    branch: "feat/a",
                    // As an enterprise names the accounts of its people.
                    owner: Some("fork_corp"),
                    page: 1,
                    limit: 20,
                },
            )
            .unwrap();
            assert_eq!(p["items"][0]["head"]["ref"], "feat/a");
            lookup(&base, None, Lookup::Rate)
        });
        assert!(r.is_ok());
        assert_eq!(
            req[0].target,
            "/repos/a/b/pulls?state=all&head=fork_corp%3Afeat%2Fa&per_page=20&page=1"
        );
        assert_eq!(req[1].target, "/rate_limit");
    }
}
