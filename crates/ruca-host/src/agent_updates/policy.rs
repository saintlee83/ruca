//! Request-driven, owner-approved Claude updates. Consent, a writable
//! installation and a host-selected release are independent gates.
//! There is deliberately no scheduler or background discovery here.
use super::{
    AGENTS, DENIED, Fault, INVALID, Installation, Plan, Service, Source, Version, process,
    providers,
};
use anyhow::{Result, ensure};
use ring::digest::{Context, SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use uuid::Uuid;

mod environment;
mod ledger;
pub(super) use environment::Environment;
pub(super) use ledger::operation_lock;
use ledger::{Admission, Ledger};
#[cfg(all(test, unix))]
mod tests;

const CONFLICT: Fault = (
    "agent_update_conflict",
    "The update request ID belongs to another operation",
);
const STALE: Fault = (
    "agent_consent_changed",
    "Read the current update consent and review the release again",
);
const UNAVAILABLE: Fault = (
    "agent_update_unavailable",
    "The update record could not be verified",
);
type ServiceFault<T> = Result<T, Fault>;

#[derive(Default, clap::Args)]
pub(crate) struct PolicyOptions {
    /// Read and change consent for this host-selected Claude installation. Does not permit execution.
    #[arg(long)]
    allow_agent_cli_consent: bool,
    /// Permit an explicit supervised Claude update to this reviewed X.Y.Z release only.
    #[arg(long,value_name="VERSION",requires_all=["allow_agent_cli_consent","allow_agent_cli_update"])]
    pub(super) allow_agent_cli_auto_update: Option<String>,
}
impl PolicyOptions {
    pub(super) fn enabled(&self) -> bool {
        self.allow_agent_cli_consent || self.allow_agent_cli_auto_update.is_some()
    }
}

pub(crate) fn handles_policy(method: &str) -> bool {
    matches!(
        method,
        "agentCliUpdate.consentGet"
            | "agentCliUpdate.consentSet"
            | "agentCliUpdate.autoPlan"
            | "agentCliUpdate.autoRun"
            | "agentCliUpdate.autoResult"
            | "agentCliUpdate.autoReceipts"
    )
}

#[derive(Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Off,
    Remind,
    Auto,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Remind => "remind",
            Self::Auto => "auto",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    mode: Mode,
    expected_revision: Uuid,
}

#[derive(Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutoRequest {
    agent: String,
    request_id: String,
    retry_of_request_id: Option<String>,
    target_version: String,
    expected_revision: Uuid,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn version(raw: &str) -> Option<Version> {
    if raw.len() > 64 || !raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let v = Version::parse(raw).ok()?;
    (v.to_string() == raw).then_some(v)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn hash(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn program_id(path: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut context = Context::new(&SHA256);
    let mut bytes = vec![0; 65536];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        context.update(&bytes[..n]);
    }
    Ok(context.finish().as_ref().to_vec())
}

type Listener = watch::Receiver<Option<ServiceFault<Value>>>;
pub(super) struct Policy {
    environment: Option<Environment>,
    target: Option<Version>,
    program: Vec<u8>,
    ledger: Ledger,
    flight: Mutex<Option<(AutoRequest, Listener)>>,
}

impl Policy {
    pub(super) fn open(
        profile: &Path,
        installs: &BTreeMap<&'static str, Installation>,
        channel: &str,
        options: PolicyOptions,
        environment: Option<Environment>,
    ) -> Result<Option<Self>> {
        if !options.enabled() {
            return Ok(None);
        }
        ensure!(
            options.allow_agent_cli_consent,
            "Approve consent management first"
        );
        let i = installs
            .get("claude")
            .ok_or_else(|| anyhow::anyhow!("Select a Claude installation"))?;
        let target = options
            .allow_agent_cli_auto_update
            .as_deref()
            .map(|raw| {
                ensure!(
                    i.write,
                    "Approve the same Claude installation for manual updates"
                );
                ensure!(
                    cfg!(any(target_os = "macos", target_os = "linux")),
                    "Supervised updates require macOS or Linux"
                );
                version(raw).ok_or_else(|| anyhow::anyhow!("Use a release version in X.Y.Z form"))
            })
            .transpose()?;
        let scope = hash(&serde_json::to_vec(&(
            "claude",
            i.supplied.as_os_str(),
            channel,
        ))?);
        let program = if target.is_some() {
            program_id(&i.path)?
        } else {
            vec![]
        };
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            let file = i.path.metadata()?;
            (file.dev(), file.ino())
        };
        #[cfg(not(unix))]
        let identity = ();
        let key = hash(&serde_json::to_vec(&(
            &scope,
            i.path.as_os_str(),
            identity,
            &program,
            target.as_ref().map(Version::to_string),
        ))?);
        Ok(Some(Self {
            environment: environment.or_else(Environment::local),
            target,
            program,
            ledger: Ledger::open(profile, scope, key)?,
            flight: Mutex::new(None),
        }))
    }

    pub(super) fn busy(&self) -> bool {
        self.flight.lock().map_or(true, |active| active.is_some())
    }

    fn candidate(&self, i: &Installation, channel: &str) -> Option<Version> {
        let target = self.target.as_ref()?;
        let env = self.environment.as_ref()?;
        let (path, before) = env.native(i, channel)?;
        if !i.write
            || path != i.path
            || &before >= target
            || !matches!(
                providers::plan("claude", &before, &path),
                Plan::Run(&["update"])
            )
        {
            return None;
        }
        Some(before)
    }
}

impl Service {
    pub(crate) fn policy_capabilities(&self) -> Vec<Value> {
        let Some(settings) = self.policy.as_ref() else {
            return vec![];
        };
        let mut out = vec![json!("agent-cli-consent.v1")];
        if settings.target.is_some() {
            out.push(json!("agent-cli-auto-update.v1"));
        }
        out
    }

    pub(crate) async fn policy_query(
        self: &Arc<Self>,
        method: &str,
        params: &Value,
    ) -> ServiceFault<Value> {
        let settings = self.policy.as_ref().ok_or(DENIED)?;
        let i = self.installs.get("claude").ok_or(DENIED)?;
        match method {
            "agentCliUpdate.consentGet" | "agentCliUpdate.consentSet" => {
                let change = if method == "agentCliUpdate.consentSet" {
                    let edit: Change =
                        serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                    Some((edit.mode, edit.expected_revision))
                } else {
                    if params != &json!({}) {
                        return Err(INVALID);
                    }
                    None
                };
                let installed = settings.candidate(i, self.channel);
                let can_auto =
                    installed.is_some() && i.state.try_lock().is_ok_and(|s| i.verified(&s));
                let mut result = settings.ledger.consent(can_auto, change)?;
                if let Some(target) = &settings.target {
                    result["targetVersion"] = json!(target.to_string());
                }
                if let Some(before) = installed.filter(|_| can_auto) {
                    result["installedVersion"] = json!(before.to_string());
                }
                Ok(result)
            }
            "agentCliUpdate.autoReceipts" | "agentCliUpdate.autoResult" => {
                let id = if method == "agentCliUpdate.autoReceipts" {
                    if !params.is_null() && params != &json!({}) {
                        return Err(INVALID);
                    }
                    None
                } else {
                    Some(
                        params
                            .as_object()
                            .filter(|v| v.len() == 1)
                            .and_then(|v| v.get("requestId"))
                            .and_then(Value::as_str)
                            .filter(|s| valid_id(s))
                            .ok_or(INVALID)?,
                    )
                };
                if let Ok(_exclusive) = operation_lock(&self.profile) {
                    settings.ledger.recover()?;
                }
                match id {
                    Some(id) => settings.ledger.result(id),
                    None => settings.ledger.history(),
                }
            }
            "agentCliUpdate.autoPlan" => {
                if params != &json!({"agent":"claude"}) {
                    return Err(INVALID);
                }
                let Some(target) = &settings.target else {
                    return Ok(Value::Null);
                };
                let Ok(_gate) = self.operations.try_write() else {
                    return Ok(Value::Null);
                };
                let Ok(_exclusive) = operation_lock(&self.profile) else {
                    return Ok(Value::Null);
                };
                settings.ledger.recover()?;
                let state = i.state.lock().await;
                let Some((before, revision)) = self.offer(i, settings, &state).await? else {
                    return Ok(Value::Null);
                };
                Ok(
                    json!({"agent":"claude","installedVersion":before.to_string(),
                    "targetVersion":target.to_string(),"expectedRevision":revision}),
                )
            }
            "agentCliUpdate.autoRun" => {
                let request: AutoRequest =
                    serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                if !valid_id(&request.request_id)
                    || request.expected_revision.is_nil()
                    || request
                        .retry_of_request_id
                        .as_deref()
                        .is_some_and(|s| !valid_id(s) || s == request.request_id)
                    || version(&request.target_version).is_none()
                    || !AGENTS.contains(&request.agent.as_str())
                {
                    return Err(INVALID);
                }
                if request.agent != "claude"
                    || !i.write
                    || settings.target.is_none()
                    || version(&request.target_version) != settings.target
                {
                    return Err(DENIED);
                }
                self.request_automatic(settings, request).await
            }
            _ => Err(INVALID),
        }
    }

    async fn offer(
        &self,
        i: &Installation,
        policy: &Policy,
        state: &Option<super::Stamp>,
    ) -> ServiceFault<Option<(Version, Uuid)>> {
        let Some(before) = policy.candidate(i, self.channel) else {
            return Ok(None);
        };
        let consent = policy.ledger.consent(true, None)?;
        if consent["effective"] != "auto" || !i.verified(state) || !environment::idle(&self.profile)
        {
            return Ok(None);
        }
        let env = policy.environment.as_ref().ok_or(DENIED)?;
        if program_id(&i.path).ok().as_ref() != Some(&policy.program)
            || !env.probe(&i.path, &before).await
            || self.releases.fresh(Source::Claude(self.channel)).await != policy.target
            || policy.candidate(i, self.channel).as_ref() != Some(&before)
            || !i.verified(state)
            || program_id(&i.path).ok().as_ref() != Some(&policy.program)
            || !environment::idle(&self.profile)
            || policy.ledger.consent(true, None)? != consent
        {
            return Ok(None);
        }
        let rev = serde_json::from_value(consent["revision"].clone()).map_err(|_| UNAVAILABLE)?;
        Ok(Some((before, rev)))
    }

    async fn request_automatic(
        self: &Arc<Self>,
        policy: &Policy,
        req: AutoRequest,
    ) -> ServiceFault<Value> {
        let mut watch = {
            let mut current = policy.flight.lock().map_err(|_| UNAVAILABLE)?;
            if let Some((active, receiver)) = current.as_ref() {
                if active.request_id != req.request_id {
                    return policy.ledger.contended(&req);
                }
                if *active != req {
                    return Err(CONFLICT);
                }
                receiver.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                *current = Some((req.clone(), rx.clone()));
                let service = self.clone();
                tokio::spawn(async move {
                    let outcome = service.run_automatic(&req).await;
                    if let Some(policy) = &service.policy
                        && let Ok(mut active) = policy.flight.lock()
                    {
                        active.take();
                    }
                    // A client receiving the finished receipt may immediately
                    // submit an eligible retry on another connection.
                    tx.send_replace(Some(outcome));
                });
                rx
            }
        };
        let result = watch
            .wait_for(|v| v.is_some())
            .await
            .map_err(|_| UNAVAILABLE)?
            .clone();
        result.ok_or(UNAVAILABLE)?
    }

    async fn run_automatic(&self, req: &AutoRequest) -> ServiceFault<Value> {
        let policy = self.policy.as_ref().ok_or(DENIED)?;
        let i = self.installs.get("claude").ok_or(DENIED)?;
        let busy = || match policy.ledger.admit(req, None)? {
            Admission::Existing(record) => Ok(record),
            Admission::Launch => Err(UNAVAILABLE),
        };
        let Ok(_gate) = self.operations.try_write() else {
            return policy.ledger.contended(req);
        };
        let Ok(_lease) = operation_lock(&self.profile) else {
            return policy.ledger.contended(req);
        };
        policy.ledger.recover()?;
        if let Some(old) = policy.ledger.replay(req)? {
            return Ok(old);
        }
        if i.flight.lock().map_err(|_| UNAVAILABLE)?.is_some() {
            return busy();
        }
        let mut state = i.state.lock().await;
        let current = policy.ledger.consent(true, None)?;
        if current["revision"] != req.expected_revision.to_string()
            || current["effective"] != "auto"
        {
            return Err(STALE);
        }
        let Some((before, revision)) = self.offer(i, policy, &state).await? else {
            return busy();
        };
        if revision != req.expected_revision {
            return Err(STALE);
        }
        let env = policy.environment.as_ref().ok_or(DENIED)?;
        let target = policy.target.as_ref().ok_or(DENIED)?;
        i.last_probe.lock().map_err(|_| UNAVAILABLE)?.take();
        if policy.candidate(i, self.channel).as_ref() != Some(&before) || !i.verified(&state) {
            return busy();
        }
        match policy.ledger.admit(req, Some(&before.to_string()))? {
            Admission::Existing(record) => return Ok(record),
            Admission::Launch => (),
        }
        let update =
            process::invoke_at("claude", &i.path, &["update"], false, Some(&env.home)).await;
        let failure = if update.is_err() {
            Some("install")
        } else if let Some((path, release)) = env.native(i, self.channel)
            && &release == target
            && env.probe(&path, target).await
            && env.native(i, self.channel) == Some((path, release))
        {
            None
        } else {
            Some("verification")
        };
        if !i.verified(&state) {
            *state = None;
        }
        let result = policy.ledger.settle(req, failure);
        let _ = self.finished.send(i.agent);
        result
    }
}
