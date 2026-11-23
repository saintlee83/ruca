use crate::{canonical_path, git, invalid};
use reqwest::{blocking::Client, header::ACCEPT, redirect::Policy};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read},
    path::Path,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub is_draft: bool,
}

fn slug(remote: &str) -> Option<&str> {
    let name = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
        "git://github.com/",
    ]
    .into_iter()
    .find_map(|prefix| remote.strip_prefix(prefix))?
    .trim_end_matches('/');
    let name = name.strip_suffix(".git").unwrap_or(name);
    let (owner, repo) = name.split_once('/')?;
    [owner, repo]
        .iter()
        .all(|s| {
            !s.is_empty()
                && !s.starts_with(['.', '-'])
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
        .then_some(name)
}

fn request(path: &Path, suffix: &str, accept: &str) -> io::Result<reqwest::blocking::Response> {
    let path = canonical_path(path)?;
    let origin = git::git(&path)
        .args(["remote", "get-url", "origin"])
        .output()?;
    let repo = std::str::from_utf8(&origin.stdout)
        .ok()
        .and_then(|s| slug(s.trim_end_matches(['\r', '\n'])))
        .filter(|_| origin.status.success())
        .ok_or_else(|| invalid("This project needs a GitHub.com origin remote"))?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(Policy::none())
        .user_agent(concat!("orca-rust/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(io::Error::other)?;
    let mut request = client
        .get(format!("https://api.github.com/repos/{repo}/pulls{suffix}"))
        .header(ACCEPT, accept)
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|s| !s.is_empty()))
    {
        request = request.bearer_auth(token);
    }
    let response = request.send().map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "GitHub returned HTTP {}. Check repository access and API rate limits.",
            response.status().as_u16()
        )));
    }
    Ok(response)
}

#[derive(Deserialize)]
struct ApiPull {
    number: u64,
    title: String,
    #[serde(default)]
    draft: bool,
    head: Branch,
    base: Branch,
}
#[derive(Deserialize)]
struct Branch {
    r#ref: String,
}

pub fn pulls(path: &Path) -> io::Result<Vec<PullRequest>> {
    let response = request(
        path,
        "?state=open&per_page=100",
        "application/vnd.github+json",
    )?;
    let mut data = Vec::new();
    const LIMIT: u64 = 8 * 1024 * 1024;
    response.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(invalid("GitHub list exceeds 8 MiB"));
    }
    let rows: Vec<ApiPull> = serde_json::from_slice(&data)?;
    Ok(rows
        .into_iter()
        .map(|row| PullRequest {
            number: row.number,
            title: row.title,
            head_ref_name: row.head.r#ref,
            base_ref_name: row.base.r#ref,
            is_draft: row.draft,
        })
        .collect())
}

pub fn pull_diff(path: &Path, number: u64) -> io::Result<crate::Changes> {
    if number == 0 {
        return Err(invalid("Expected a positive pull request number"));
    }
    let response = request(path, &format!("/{number}"), "application/vnd.github.diff")?;
    let mut data = Vec::new();
    const LIMIT: usize = 256 * 1024;
    response.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    let truncated = data.len() > LIMIT;
    data.truncate(LIMIT);
    Ok(crate::Changes {
        text: String::from_utf8_lossy(&data).into_owned(),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_github_origin_can_select_the_credential_destination() {
        for remote in [
            "git@github.com:Org/repo.git",
            "https://github.com/Org/repo",
            "ssh://git@github.com/Org/repo.git",
        ] {
            assert_eq!(slug(remote), Some("Org/repo"));
        }
        for remote in [
            "https://github.com.attacker.invalid/a/b",
            "https://github.com/user/a/b",
            "https://github.com/../repo",
            "https://github.com/org/repo?other",
            "https://example.invalid/org/repo",
            "https://github.com/@example.com/repo",
        ] {
            assert!(slug(remote).is_none());
        }
    }
}
