//! Rerun the GitHub Actions runs of the commit on screen. Each run is requested at most once.
//! GitHub counts a run's attempts, so a lost or refused answer is settled by reading the run again.
use super::super::{Report, Runner, View, details::Api, observe_with};
use super::{head, invalid, read_json, request, workflows};
use crate::github::HttpFailure;
use reqwest::{Method, StatusCode};
use serde_json::Value;
use std::{collections::BTreeSet, io, time::Duration};

const ACCEPT: &str = "application/vnd.github+json";
/// GitHub refuses to rerun a run that was created longer ago than this.
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

impl Report {
    /// The Actions check suites that can be rerun: finished, and with a failure if only those count.
    fn finished_suites(&self, failed_only: bool) -> BTreeSet<u64> {
        let (mut finished, mut running) = (BTreeSet::new(), BTreeSet::new());
        for check in &self.checks {
            let Runner::Actions(Some(suite)) = check.runner else {
                continue;
            };
            if check.status != "completed" {
                running.insert(suite);
            } else if !failed_only
                || matches!(
                    check.conclusion,
                    Some("failure" | "timed_out" | "cancelled")
                )
            {
                finished.insert(suite);
            }
        }
        &finished - &running
    }

    pub fn can_rerun(&self, failed_only: bool) -> bool {
        !self.finished_suites(failed_only).is_empty()
    }
}

struct Run {
    id: u64,
    name: String,
    attempt: u64,
    completed: bool,
    too_old: bool,
}

impl Run {
    fn read(base: &str, id: u64, sha: &str, token: Option<&str>) -> io::Result<Self> {
        let path = format!("/actions/runs/{id}");
        let row: Value = read_json(request(Method::GET, base, &path, ACCEPT, None, token)?)?;
        if row["id"].as_u64() != Some(id)
            || !row["head_sha"]
                .as_str()
                .is_some_and(|head| head.eq_ignore_ascii_case(sha))
        {
            return Err(invalid("GitHub returned a different workflow run."));
        }
        Ok(Self {
            id,
            name: row["name"].as_str().unwrap_or("The workflow").to_owned(),
            attempt: row["run_attempt"]
                .as_u64()
                .ok_or_else(|| invalid("GitHub did not return the attempt of a workflow run."))?,
            completed: row["status"] == "completed",
            too_old: row["created_at"]
                .as_str()
                .and_then(|time| time.parse::<jiff::Timestamp>().ok())
                .is_some_and(|time| {
                    jiff::Timestamp::now().duration_since(time).unsigned_abs() > MAX_AGE
                }),
        })
    }

    fn rerun(
        &self,
        base: &str,
        sha: &str,
        failed_only: bool,
        token: Option<&str>,
    ) -> io::Result<()> {
        let action = if failed_only {
            "rerun-failed-jobs"
        } else {
            "rerun"
        };
        let path = format!("/actions/runs/{}/{action}", self.id);
        let refused = match request(Method::POST, base, &path, ACCEPT, None, token) {
            Ok(reply) if reply.status() == StatusCode::CREATED => return Ok(()),
            Ok(_) => None,
            Err(error) => error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<HttpFailure>())
                .map(|failure| failure.0)
                .filter(|status| *status < 500 && *status != 408),
        };
        let name = &self.name;
        let now = Self::read(base, self.id, sha, token);
        let started = now
            .as_ref()
            .is_ok_and(|now| now.attempt > self.attempt || !now.completed);
        let Some(status) = refused else {
            return match now {
                Ok(_) if started => Ok(()),
                Ok(_) => Err(io::Error::other(format!(
                    "GitHub's reply was lost, but {name} is still at attempt {}, so it was not rerun. You can try again.",
                    self.attempt
                ))),
                Err(_) => Err(io::Error::other(format!(
                    "GitHub's reply was lost, so it is unknown whether {name} was rerun. Check it on GitHub before trying again.",
                ))),
            };
        };
        // One run in this state does not stop the others, so these two are InvalidInput.
        if started {
            return Err(invalid(format!("{name} was already started again.")));
        }
        if status != 401 && self.too_old {
            return Err(invalid(format!(
                "{name} is too old to rerun. GitHub allows it for 30 days. Push a new commit to run it again."
            )));
        }
        Err(match status {
            401 | 403 | 404 => io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "GitHub refused to rerun {name} (HTTP {status}). Check that the selected account may write to Actions in this repository and is within its API rate limit."
                ),
            ),
            _ => io::Error::other(format!(
                "GitHub refused to rerun {name} (HTTP {status}). Open it on GitHub for the reason."
            )),
        })
    }
}

fn changed() -> io::Error {
    invalid(
        "The pull request has a new head commit, so nothing was rerun. Refresh it to see the new checks.",
    )
}

/// Returns how many runs were started. An error says what is known about every other run.
pub(in crate::github) fn rerun(
    base: &str,
    number: u64,
    sha: &str,
    failed_only: bool,
    token: Option<&str>,
) -> io::Result<usize> {
    if token.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Select a GitHub account, or set GH_TOKEN or GITHUB_TOKEN, to rerun checks.",
        ));
    }
    let unread = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("Could not check the current runs, so nothing was rerun. {error}"),
        )
    };
    let api = Api::open(base, token, Duration::from_secs(300))?;
    let report = observe_with(&api, number, None, View::Owner).map_err(unread)?;
    if !report.head_sha.eq_ignore_ascii_case(sha) {
        return Err(changed());
    }
    let suites = report.finished_suites(failed_only);
    let mut runs = Vec::new();
    if !suites.is_empty() {
        for id in workflows(base, sha, &suites, token).map_err(unread)? {
            runs.push(Run::read(base, id, sha, token).map_err(unread)?);
        }
    }
    // A run can still have jobs that no check shows yet.
    runs.retain(|run| run.completed);
    if runs.is_empty() {
        return Err(invalid(
            "No finished GitHub Actions run can be rerun now. Nothing was sent.",
        ));
    }
    if !head(base, number, token)
        .map_err(unread)?
        .eq_ignore_ascii_case(sha)
    {
        return Err(changed());
    }
    let mut started = 0;
    let mut problems = Vec::new();
    for run in &runs {
        match run.rerun(base, sha, failed_only, token) {
            Ok(()) => started += 1,
            Err(error) => {
                let next = error.kind() == io::ErrorKind::InvalidInput;
                problems.push(error);
                if !next {
                    break;
                }
            }
        }
    }
    let Some(first) = problems.first() else {
        return Ok(started);
    };
    let mut message = problems
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    if runs.len() > 1 {
        message = format!(
            "{started} of {} reruns were confirmed. {message}",
            runs.len()
        );
    }
    Err(io::Error::new(first.kind(), message))
}

#[cfg(test)]
mod tests;
