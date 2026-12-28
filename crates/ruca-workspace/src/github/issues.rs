mod conversation;
pub mod create;
pub use conversation::{COMMENTS_PER_PAGE, Operation, Target};

use super::{check_body, read_json, repository_url, request, token};
use crate::invalid;
use reqwest::{Method, header::LINK};
use serde_json::{Value, json};
use std::{io, path::Path};

/// GitHub Tasks only accepts these sources. One must never be inferred from a
/// title, URL in a body or a PR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Remote {
    #[default]
    Origin,
    Upstream,
    /// The repository of an item in a GitHub project, which need not be a remote of the
    /// checkout. The origin only selects the account.
    Project,
}

impl Remote {
    fn name(self) -> &'static str {
        match self {
            Self::Origin | Self::Project => "origin",
            Self::Upstream => "upstream",
        }
    }

    /// Where the pull requests of `repo` are. For any other repository than upstream that is
    /// origin, and the caller compares.
    pub(super) fn with(path: &Path, repo: &str) -> Self {
        match super::remote_of(path, repo) {
            Some("upstream") => Self::Upstream,
            _ => Self::Origin,
        }
    }

    pub(super) fn selection(self, path: &Path) -> io::Result<super::instance::Selection> {
        let result = super::instance::Target::for_remote(path, self.name())?;
        if result.target.web != super::instance::PUBLIC {
            return Err(invalid(format!(
                "Choose a GitHub.com {} remote for Tasks.",
                self.name()
            )));
        }
        Ok(result)
    }

    /// The selected account at `repo`, or at the remote where that is another repository.
    pub(super) fn reach(self, path: &Path, repo: &str) -> io::Result<super::instance::Selection> {
        let mut result = self.selection(path)?;
        if self == Self::Project {
            let slug = repo.to_ascii_lowercase();
            result.target.base = format!("https://api.github.com/repos/{slug}");
            result.target.slug = slug;
        }
        Ok(result)
    }

    pub(super) fn changed(self) -> io::Error {
        match self {
            Self::Project => invalid(
                "Another GitHub account is selected than the one that read this project, so nothing was sent. Go back and refresh the project.",
            ),
            _ => super::people::changed(),
        }
    }
}

pub enum State {
    Open,
    Closed,
    All,
}
impl State {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }
}

pub enum Action<'a> {
    List {
        state: State,
        page: u32,
        limit: u16,
    },
    Show(u64),
    Create {
        title: &'a str,
        body: &'a str,
    },
    Edit {
        number: u64,
        title: Option<&'a str>,
        body: Option<&'a str>,
        open: Option<bool>,
    },
    Comments {
        number: u64,
        page: u32,
        limit: u16,
    },
    Comment {
        number: u64,
        body: &'a str,
    },
}

pub fn run(path: &Path, action: Action<'_>) -> io::Result<Value> {
    action.send(
        &format!("{}/issues", repository_url(path)?),
        token(path)?.as_deref(),
    )
}

fn fields(title: Option<&str>, body: Option<&str>) -> io::Result<Value> {
    let mut data = json!({});
    if let Some(title) = title {
        if title.trim().is_empty() || title.len() > 1024 || title.chars().any(char::is_control) {
            return Err(invalid("Supply a nonempty, single-line issue title"));
        }
        data["title"] = title.into();
    }
    if let Some(body) = body {
        check_body(body, true)?;
        data["body"] = body.into();
    }
    Ok(data)
}

fn check_issue(value: Value, number: Option<u64>) -> io::Result<Value> {
    let actual = value["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("GitHub returned no issue number"))?;
    if number.is_some_and(|n| n != actual) {
        return Err(invalid("GitHub returned a different issue"));
    }
    if value.get("pull_request").is_some() {
        return Err(invalid("That number belongs to a pull request"));
    }
    Ok(value)
}

impl Action<'_> {
    fn send(&self, base: &str, token: Option<&str>) -> io::Result<Value> {
        self.send_checked(base, token, None, None, || true)
    }

    fn send_checked(
        &self,
        base: &str,
        token: Option<&str>,
        target: Option<&Target>,
        previous_body: Option<&str>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<Value> {
        if token.is_none()
            && matches!(
                self,
                Self::Create { .. } | Self::Edit { .. } | Self::Comment { .. }
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Set GH_TOKEN or GITHUB_TOKEN to update this GitHub repository",
            ));
        }
        let api = |method, suffix: &str, body| {
            // A target check may have blocked on GitHub. Revalidate the
            // selected account and remote immediately before each write.
            if method != Method::GET && !still_selected() {
                return Err(invalid(
                    "The selected GitHub repository or account changed. Refresh the issue.",
                ));
            }
            request(
                method,
                base,
                suffix,
                "application/vnd.github+json",
                body,
                token,
            )
        };
        let number = match *self {
            Self::Show(n)
            | Self::Edit { number: n, .. }
            | Self::Comments { number: n, .. }
            | Self::Comment { number: n, .. } => Some(n),
            _ => None,
        };
        if number == Some(0) {
            return Err(invalid("Supply a positive issue number"));
        }
        let path = number.map(|n| format!("/{n}")).unwrap_or_default();
        let checked = |value| match target {
            Some(target) => target.check_issue(&value).map(|()| value),
            None => check_issue(value, number),
        };
        let current = || checked(read_json(api(Method::GET, &path, None)?)?);
        match self {
            Self::List { page, limit, .. } | Self::Comments { page, limit, .. } => {
                if *page == 0 || !(1..=100).contains(limit) {
                    return Err(invalid(
                        "Supply a positive page and 1 to 100 results per page",
                    ));
                }
                let mut issue = None;
                let endpoint = match self {
                    Self::List { state, .. } => {
                        format!("?state={}&per_page={limit}&page={page}", state.as_str())
                    }
                    _ => {
                        issue = Some(current()?);
                        format!("{path}/comments?per_page={limit}&page={page}")
                    }
                };
                let response = api(Method::GET, &endpoint, None)?;
                let has_next = response
                    .headers()
                    .get(LINK)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| s.split(',').any(|l| l.contains("rel=\"next\"")));
                let mut items: Vec<Value> = read_json(response)?;
                if matches!(self, Self::List { .. }) {
                    items.retain(|i| i.get("pull_request").is_none());
                }
                let mut result = json!({"nextPage":if has_next {page.checked_add(1)} else {None}});
                if let (Some(target), Some(issue)) = (target, issue) {
                    target.check_comments(&items)?;
                    result["issue"] = issue;
                }
                result["items"] = Value::Array(items);
                Ok(result)
            }
            Self::Show(_) => current(),
            Self::Create { title, body } => check_issue(
                read_json(api(
                    Method::POST,
                    "",
                    Some(fields(Some(title), Some(body))?),
                )?)?,
                None,
            ),
            Self::Edit {
                title, body, open, ..
            } => {
                let mut data = fields(*title, *body)?;
                if let Some(open) = open {
                    data["state"] = if *open { "open" } else { "closed" }.into();
                }
                if data.as_object().unwrap().is_empty() {
                    return Err(invalid("Supply an issue change"));
                }
                let original = current()?;
                if previous_body
                    .is_some_and(|before| original["body"].as_str().unwrap_or_default() != before)
                {
                    return Err(invalid(
                        "The issue description changed on GitHub. Refresh the issue and compare your draft before saving.",
                    ));
                }
                checked(read_json(api(Method::PATCH, &path, Some(data))?)?)
            }
            Self::Comment { body, .. } => {
                check_body(body, false)?;
                current()?;
                let comment: Value = read_json(api(
                    Method::POST,
                    &format!("{path}/comments"),
                    Some(json!({"body":body})),
                )?)?;
                if comment["id"].as_u64().is_none_or(|id| id == 0) {
                    return Err(invalid("GitHub did not confirm the comment"));
                }
                if let Some(target) = target {
                    target.check_comments(std::slice::from_ref(&comment))?;
                }
                Ok(comment)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    #[test]
    fn pagination_filters_prs_and_an_issue_edit_never_updates_a_pr() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/repos/a/b/issues", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (route, body, headers) in [
                (
                    "/repos/a/b/issues?state=all&per_page=2&page=1",
                    json!([{"number":3},{"number":2,"pull_request":{}}]),
                    "Link: <https://api.github.com/repos/a/b/issues?page=2>; rel=\"next\"\r\n",
                ),
                (
                    "/repos/a/b/issues/2",
                    json!({"number":2,"pull_request":{}}),
                    "",
                ),
            ] {
                let (mut conn, _) = listener.accept().unwrap();
                let mut req = BufReader::new(&mut conn);
                let mut line = String::new();
                req.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {route} HTTP/1.1\r\n"));
                for line in req.lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let b = body.to_string();
                write!(conn,"HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{b}",b.len()).unwrap();
            }
        });
        let data = Action::List {
            state: State::All,
            page: 1,
            limit: 2,
        }
        .send(&base, None)
        .unwrap();
        assert_eq!(data, json!({"items":[{"number":3}],"nextPage":2}));
        let err = Action::Edit {
            number: 2,
            title: Some("wrong target"),
            body: None,
            open: None,
        }
        .send(&base, Some("local"))
        .unwrap_err();
        assert!(err.to_string().contains("pull request"));
        server.join().unwrap();
    }
}
