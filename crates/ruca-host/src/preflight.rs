//! Check installed tools without returning paths, credentials, user names or CLI output.
mod models;
use crate::{
    child_tree,
    executable::Executable,
    shares::{DENIED, Fault, INVALID, Shares},
};
use anyhow::Result;
use ruca_workspace::diagnostics::{locate, search_path};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const UNAVAILABLE: Fault = ("preflight_unavailable", "Host tool checks are unavailable");

pub(super) struct Checks {
    gh: Option<Executable>,
    glab: Option<Executable>,
    models: models::Grants,
    cache: Mutex<Option<(Instant, Value)>>,
}

async fn probe(tool: Option<&Executable>, cwd: &Path, host: &str) -> Result<Option<bool>, Fault> {
    let Some(tool) = tool else { return Ok(None) };
    let mut cmd = child_tree::command(tool.check()?).map_err(|_| UNAVAILABLE)?;
    cmd.args(["auth", "status", "--hostname", host])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GLAB_NO_UPDATE_NOTIFIER", "1");
    let (_, _, ok) = child_tree::capture(cmd, false, 0, Duration::from_secs(5))
        .await
        .map_err(|_| UNAVAILABLE)?;
    Ok(Some(ok))
}

impl Checks {
    pub(super) fn open(
        gh: Option<&Path>,
        glab: Option<&Path>,
        writes: [&Shares; 4],
    ) -> Result<Self> {
        let capture = |p| Executable::open(p, std::iter::empty(), writes);
        Ok(Self {
            gh: gh.map(capture).transpose()?,
            glab: glab.map(capture).transpose()?,
            models: models::Grants::default(),
            cache: Mutex::default(),
        })
    }
    pub(super) fn gitlab_enabled(&self) -> bool {
        self.glab.is_some()
    }
    pub(super) async fn query(
        &self,
        cwd: &Path,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        if method == "gitlab.diagnoseAuth" {
            if self.glab.is_none() {
                return Err(DENIED);
            }
            if !params.as_object().is_some_and(|p| p.is_empty()) {
                return Err(INVALID);
            }
            let mut cache = self
                .cache
                .try_lock()
                .map_err(|_| ("preflight_busy", "Host checks are in progress"))?;
            let authenticated = probe(self.glab.as_ref(), cwd, "gitlab.com")
                .await?
                .ok_or(DENIED)?;
            *cache = None;
            return Ok(json!({
                "glabAvailable":true,"authenticated":authenticated,
                "hosts":if authenticated {vec!["gitlab.com"]}else{vec![]},
                "activeHost":authenticated.then_some("gitlab.com"),"envTokenInProcess":null,
                "error":(!authenticated).then_some("GitLab CLI could not confirm a gitlab.com login")
            }));
        }
        let p = params.as_object().ok_or(INVALID)?;
        if p.keys().any(|k| k != "force") {
            return Err(INVALID);
        }
        let force = p
            .get("force")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        let mut cache = self.cache.lock().await;
        if !force
            && let Some((at, value)) = &*cache
            && at.elapsed() < Duration::from_secs(30)
        {
            return Ok(value.clone());
        }
        let path = search_path().map_err(|_| UNAVAILABLE)?;
        let (gh, glab) = tokio::try_join!(
            probe(self.gh.as_ref(), cwd, "github.com"),
            probe(self.glab.as_ref(), cwd, "gitlab.com")
        )?;
        let result = json!({
            "git":{"installed":locate("git",&path).is_some()},
            "gh":{"installed":self.gh.is_some()||locate("gh",&path).is_some(),"authenticated":gh},
            "glab":{"installed":self.glab.is_some()||locate("glab",&path).is_some(),"authenticated":glab}
        });
        *cache = Some((Instant::now(), result.clone()));
        Ok(result)
    }
}
