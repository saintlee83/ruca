//! Project field suggestions from the selected checkout's repository.
use super::{ACCEPT, page_rows};
use crate::github::{api_request, instance::Target, invalid};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum FieldOptions<'a> {
    Labels,
    Assignees(&'a [String]),
}

impl FieldOptions<'_> {
    pub fn run(self, path: &Path, owner: Option<&str>) -> io::Result<Value> {
        let pinned = Target::selection(path)?;
        if owner.is_some_and(|owner| {
            !pinned
                .target
                .slug
                .split_once('/')
                .is_some_and(|(selected, _)| selected.eq_ignore_ascii_case(owner))
        }) {
            return Err(invalid("Choose the owner of the selected GitHub checkout"));
        }
        self.list_at(&pinned.target.base, pinned.token.as_deref(), || {
            Target::selection(path).is_ok_and(|now| now == pinned)
        })
    }

    pub(crate) fn list_at(
        self,
        base: &str,
        token: Option<&str>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<Value> {
        let verify = || {
            if still_selected() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "GitHub repository or account changed",
                ))
            }
        };
        let (endpoint, key, seeds) = match self {
            Self::Labels => ("labels", "labels", &[][..]),
            Self::Assignees(logins) => ("assignees", "users", logins),
        };
        if seeds.len() > 256
            || seeds
                .iter()
                .any(|s| s.is_empty() || s.len() > 100 || s.chars().any(char::is_control))
        {
            return Err(invalid("Expected at most 256 bounded seed logins"));
        }
        let client = crate::api::client()?;
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        let mut encoded = 0usize;
        for page in 1..=100 {
            verify()?;
            let url = format!("{base}/{endpoint}?per_page=100&page={page}");
            let time = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "GitHub field options timed out")
                })?;
            let response = api_request(&client, reqwest::Method::GET, &url, ACCEPT, token)
                .timeout(time)
                .send()
                .map_err(io::Error::other)?;
            let (rows, more) = page_rows(response, 100)?;
            for row in rows {
                let item = match self {
                    Self::Labels => {
                        let Some(name) = row["name"].as_str().filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        json!(name)
                    }
                    Self::Assignees(_) => {
                        let Some(login) = row["login"].as_str().filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        if !seen.insert(login.to_owned()) {
                            continue;
                        }
                        json!({"login":login,"avatarUrl":row["avatar_url"].as_str().unwrap_or_default(),"name":null})
                    }
                };
                encoded += serde_json::to_vec(&item)?.len() + 1;
                if encoded > 3 * 1024 * 1024 {
                    return Err(invalid("GitHub field options exceed the response limit"));
                }
                result.push(item);
            }
            if !more {
                verify()?;
                for login in seeds {
                    if seen.insert(login.clone()) {
                        result.push(json!({"login":login,"name": null,"avatarUrl":""}));
                    }
                }
                return Ok(json!({"ok":true,(key):result}));
            }
        }
        Err(invalid("GitHub field options exceed 100 pages"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve_raw;

    #[test]
    fn next_pages_stay_on_the_selected_repository_and_seed_only_missing_logins() {
        let seeds = vec!["a".into(), "new".into(), "new".into()];
        let replies = vec![
            (
                200,
                vec![(
                    "Link".into(),
                    "<https://elsewhere.invalid/users>; rel=\"next\"".into(),
                )],
                br#"[{"login":"a","avatar_url":"avatar","private":"other"}]"#.to_vec(),
            ),
            (200, vec![], br#"[{"login":"b"},{"login":"a"}]"#.to_vec()),
        ];
        let (result, requests) = serve_raw(replies, |origin| {
            FieldOptions::Assignees(&seeds).list_at(
                &format!("{origin}/api/v3/repos/org/repo"),
                Some("test-account"),
                || true,
            )
        });
        assert_eq!(
            result.unwrap(),
            json!({"ok":true,"users":[{"login":"a","name":null,"avatarUrl":"avatar"},{"login":"b","name":null,"avatarUrl":""},{"login":"new","name":null,"avatarUrl":""}]})
        );
        assert_eq!(requests.len(), 2);
        for (i, req) in requests.iter().enumerate() {
            assert_eq!(
                req.target,
                format!(
                    "/api/v3/repos/org/repo/assignees?per_page=100&page={}",
                    i + 1
                )
            );
            assert!(
                req.headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer test-account")
            );
        }
    }
    #[test]
    fn a_revoked_grant_stops_before_the_next_provider_page() {
        let checks = std::cell::Cell::new(0);
        let (result, req) = serve_raw(
            vec![(
                200,
                vec![("Link".into(), "<next>; rel=\"next\"".into())],
                b"[]".to_vec(),
            )],
            |base| {
                FieldOptions::Labels.list_at(base, None, || {
                    let n = checks.get();
                    checks.set(n + 1);
                    n == 0
                })
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(req.len(), 1);
    }
    #[test]
    fn labels_are_projected_and_provider_denial_is_an_error() {
        for (status, body) in [
            (200, r#"[{"name":"bug","extra":5},{"name":""}]"#),
            (403, "[]"),
        ] {
            let (result, requests) =
                serve_raw(vec![(status, vec![], body.as_bytes().to_vec())], |url| {
                    FieldOptions::Labels.list_at(&format!("{url}/repos/org/repo"), None, || true)
                });
            assert_eq!(
                requests[0].target,
                "/repos/org/repo/labels?per_page=100&page=1"
            );
            if status == 200 {
                assert_eq!(result.unwrap(), json!({"ok":true,"labels":["bug"]}));
            } else {
                assert!(result.is_err());
            }
        }
        assert!(
            FieldOptions::Assignees(&["bad\nlogin".into()])
                .list_at("", None, || true)
                .is_err()
        );
    }
}
