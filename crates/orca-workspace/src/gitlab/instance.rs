//! Select one HTTPS authority from owner configuration before reading its token.
use super::*;

pub fn instance_origin(host: &str) -> io::Result<Url> {
    if host.is_empty()
        || host.len() > 260
        || host
            .bytes()
            .any(|c| !c.is_ascii_graphic() || matches!(c, b'/' | b'\\' | b'@' | b'?' | b'#' | b'%'))
    {
        return Err(invalid("Expected a GitLab HTTPS hostname or host:port"));
    }
    let url = Url::parse(&format!("https://{host}/"))
        .map_err(|_| invalid("Invalid GitLab instance host"))?;
    if url.host_str().is_none() || host.ends_with(':') || url.port() == Some(0) {
        return Err(invalid("Invalid GitLab instance host or port"));
    }
    let dns = url.host_str().unwrap();
    if !dns.starts_with('[')
        && dns.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(invalid("Invalid GitLab hostname"));
    }
    Ok(url)
}

pub(super) fn credentials(
    path: &Path,
    host: Option<&str>,
) -> io::Result<(Url, Option<HeaderValue>)> {
    let account = crate::accounts::selected(crate::accounts::Service::Gitlab, path)?;
    let instance = instance_origin(
        account
            .as_ref()
            .and_then(|a| a.gitlab_host.as_deref())
            .unwrap_or("gitlab.com"),
    )?;
    if let Some(host) = host
        && instance_origin(host)? != instance
    {
        return Err(invalid("GitLab host does not match the selected account"));
    }
    let raw = match account {
        Some(refs) => Some(crate::accounts::required(&refs.token_env)?),
        None => std::env::var("GITLAB_TOKEN").ok().filter(|s| !s.is_empty()),
    };
    let token = raw
        .map(|s| {
            let mut value = HeaderValue::from_str(&s)
                .map_err(|_| invalid("Invalid selected GitLab token header"))?;
            value.set_sensitive(true);
            Ok::<_, io::Error>(value)
        })
        .transpose()?;
    Ok((instance, token))
}

fn project_path(path: &str) -> Option<&str> {
    (path.len() <= 1024
        && path.contains('/')
        && path.split('/').all(|s| {
            !s.is_empty()
                && s.len() <= 255
                && !s.starts_with(['.', '-'])
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }))
    .then_some(path)
}

fn strip_prefix_ci<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|s| s.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

pub(super) fn remote_project(instance: &Url, remote: &str) -> Option<String> {
    let path = if let Some(remote) = strip_prefix_ci(remote, "https://") {
        let (host, path) = remote.split_once('/')?;
        (instance_origin(host).ok()?.origin() == instance.origin()).then_some(path)?
    } else if let Some(remote) = strip_prefix_ci(remote, "ssh://git@") {
        let (authority, path) = remote.split_once('/')?;
        let host = instance_origin(authority).ok()?;
        (host.host() == instance.host()).then_some(path)?
    } else {
        let rest = strip_prefix_ci(remote, "git@")?;
        let (host, path) = rest.rsplit_once(':')?;
        // SCP-style remotes have no port. Bracketed IPv6 contains its own colons.
        if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
            return None;
        }
        let host = instance_origin(host).ok()?;
        (host.host() == instance.host()).then_some(path)?
    };
    let path = path.trim_end_matches('/');
    project_path(path.strip_suffix(".git").unwrap_or(path)).map(str::to_owned)
}

impl GitLab {
    pub(super) fn select_project(&mut self, reference: &str) -> io::Result<()> {
        let bad = || {
            invalid(
                "Expected a project ID or namespaced project path on the selected GitLab instance",
            )
        };
        // Keep the raw path until validation so a URL parser cannot normalize traversal.
        let raw = if let Some(url) = strip_prefix_ci(reference, "https://") {
            let (host, path) = url.split_once('/').ok_or_else(bad)?;
            if instance_origin(host)?.origin() != self.instance.origin() {
                return Err(bad());
            }
            path
        } else {
            reference
        };
        let id = if raw.bytes().all(|c| c.is_ascii_digit()) {
            Some(raw.parse::<u64>().ok().filter(|v| *v > 0).ok_or_else(bad)?)
        } else {
            None
        };
        if id.is_some() && raw != reference {
            return Err(bad());
        }
        let decoded = percent_encoding::percent_decode_str(raw)
            .decode_utf8()
            .map_err(|_| bad())?;
        if id.is_none() && project_path(&decoded).is_none() {
            return Err(bad());
        }
        let lookup = id
            .map(|n| n.to_string())
            .unwrap_or_else(|| decoded.to_string());
        let mut url = self.base.clone();
        url.path_segments_mut().unwrap().pop().push(&lookup);
        let data: Value = api::read_json(self.send(Method::GET, url, None)?)?;
        let found = data["id"].as_u64().filter(|n| *n > 0).ok_or_else(bad)?;
        let path = data["path_with_namespace"]
            .as_str()
            .and_then(project_path)
            .ok_or_else(bad)?;
        let public_url = data["web_url"].as_str().ok_or_else(bad)?;
        let (public_host, public_path) = strip_prefix_ci(public_url, "https://")
            .and_then(|url| url.split_once('/'))
            .ok_or_else(bad)?;
        if id.is_some_and(|id| id != found)
            || (id.is_none() && !decoded.eq_ignore_ascii_case(path))
            || instance_origin(public_host)?.origin() != self.instance.origin()
            || public_path != path
        {
            return Err(invalid(
                "GitLab project identity does not match the explicitly selected project",
            ));
        }
        self.project = path.to_owned();
        // Future REST calls stay on the verified numeric project even if a path is moved.
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&found.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{serve, serve_raw};
    use std::net::TcpListener;

    fn local(base: &str) -> GitLab {
        GitLab {
            client: api::client().unwrap(),
            instance: instance_origin("GIT.CORP.INVALID:8443").unwrap(),
            base: Url::parse(&format!("{base}/api/v4/projects/source%2Fmain")).unwrap(),
            project: "source/main".to_owned(),
            token: Some(HeaderValue::from_static("only-the-specified-instance")),
        }
    }
    fn project() -> Value {
        json!({"id":89,"path_with_namespace":"fork/team/repo","web_url":"https://git.corp.invalid:8443/fork/team/repo"})
    }

    #[test]
    fn remote_origin_must_match_account_and_references_stay_on_that_authority() {
        let host = instance_origin("git.corp.invalid:8443").unwrap();
        for remote in [
            "HTTPS://git.corp.invalid:8443/org/sub/repo.git",
            "ssh://git@git.corp.invalid:2222/org/sub/repo.git",
            "git@git.corp.invalid:org/sub/repo.git",
        ] {
            assert_eq!(
                remote_project(&host, remote).as_deref(),
                Some("org/sub/repo")
            );
        }
        for remote in [
            "https://git.corp.invalid/org/sub/repo",
            "https://git.corp.invalid:8443/org/../repo",
            "https://git.corp.invalid:8443/org/%2f",
            "ssh://git@gitlab.com/org/repo.git",
            "git@git.corp.invalid:443:org/repo.git",
            "https://git.corp.invalid:8443@outside.invalid/org/repo",
        ] {
            assert!(remote_project(&host, remote).is_none());
        }
        for raw in [
            "git.corp.invalid/bad",
            "git.corp.invalid@outside.invalid",
            "git.corp.invalid?x",
            "git.corp.invalid:0",
            "bad host",
            "git.corp.invalid%2f",
            "-bad.invalid",
            "http://elsewhere.invalid",
            "git.corp.invalid:",
        ] {
            assert!(instance_origin(raw).is_err());
        }
        let api = local("http://127.0.0.1:1");
        assert_eq!(
            api.iid(
                Resource::Issue,
                "https://git.corp.invalid:8443/source/main/-/issues/7"
            )
            .unwrap(),
            7
        );
        assert!(
            api.iid(
                Resource::Issue,
                "https://git.corp.invalid/source/main/-/issues/7"
            )
            .is_err()
        );
        assert!(
            api.iid(Resource::Issue, "https://gitlab.com/source/main/-/issues/7")
                .is_err()
        );
    }

    #[test]
    fn named_and_numeric_project_refs_pin_the_fork_id_for_rest_and_its_path_for_graphql() {
        let mutation = json!({"data":{"update":{"errors":[],"item":{"iid":"8","webUrl":"https://git.corp.invalid:8443/fork/team/repo/-/merge_requests/8"}}}});
        let final_mr = json!({"iid":8,"draft":false,"project_id":89});
        for (reference, encoded) in [
            ("89", "89"),
            ("fork/team/repo", "fork%2Fteam%2Frepo"),
            ("fork%2Fteam%2Frepo", "fork%2Fteam%2Frepo"),
            (
                "https://git.corp.invalid:8443/fork/team/repo",
                "fork%2Fteam%2Frepo",
            ),
        ] {
            let (r, q) = serve(
                vec![
                    (200, project().to_string()),
                    (200, mutation.to_string()),
                    (200, final_mr.to_string()),
                ],
                |base| -> io::Result<Value> {
                    let mut api = local(base);
                    api.select_project(reference)?;
                    api.edit(
                        Resource::MergeRequest,
                        "!8",
                        &Edit {
                            ready_for_review: true,
                            ..Edit::default()
                        },
                    )
                },
            );
            assert_eq!(r.unwrap(), final_mr);
            assert_eq!(q[0].target, format!("/api/v4/projects/{encoded}"));
            assert_eq!(q[1].target, "/api/graphql");
            assert_eq!(
                q[1].payload["variables"]["input"]["projectPath"],
                "fork/team/repo"
            );
            assert_eq!(q[2].target, "/api/v4/projects/89/merge_requests/8");
            assert!(
                q[0].headers
                    .contains("private-token: only-the-specified-instance")
            );
            assert!(
                q[1].headers
                    .contains("authorization: bearer only-the-specified-instance")
            );
        }
    }

    #[test]
    fn cross_host_paths_redirects_and_mismatched_project_receipts_never_receive_a_token() {
        let trap = TcpListener::bind("127.0.0.1:0").unwrap();
        trap.set_nonblocking(true).unwrap();
        let outside = format!("http://{}/must-not-run", trap.local_addr().unwrap());
        for reference in [
            "https://code.other.test/fork/repo",
            "https://git.corp.invalid/fork/repo",
            "https://git.corp.invalid:8443@other.invalid/fork/repo",
            "https://git.corp.invalid:8443/89",
            "fork/../repo",
            "fork%2F%2e%2e%2Frepo",
            "fork%252Frepo",
            "0",
            "fork/repo?x",
        ] {
            let (r, q) = serve(vec![], |base| local(base).select_project(reference));
            assert!(r.is_err() && q.is_empty(), "{reference}");
        }
        let (r, q) = serve_raw(
            vec![(302, vec![("Location".into(), outside.clone())], vec![])],
            |base| local(base).select_project("89"),
        );
        assert!(r.is_err() && q.len() == 1);
        for (key, value) in [
            ("id", json!(90)),
            ("path_with_namespace", json!("elsewhere/repo")),
            ("web_url", json!(&outside)),
        ] {
            let mut response = project();
            response[key] = value;
            let (r, q) = serve(vec![(200, response.to_string())], |base| {
                local(base).select_project("89")
            });
            assert!(r.is_err() && q.len() == 1);
        }
        let (r, q) = serve(
            vec![
                (200, project().to_string()),
                (
                    200,
                    json!({"iid":1,"project_id":90,"title":"Other"}).to_string(),
                ),
            ],
            |base| -> io::Result<Value> {
                let mut api = local(base);
                api.select_project("89")?;
                api.show(Resource::Issue, "1")
            },
        );
        assert!(r.is_err() && q[1].target.ends_with("/89/issues/1"));
        let api = local("http://127.0.0.1:1");
        assert!(
            api.request(Method::GET, Url::parse(&outside).unwrap(), None)
                .is_err()
        );
        assert_eq!(trap.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
}
