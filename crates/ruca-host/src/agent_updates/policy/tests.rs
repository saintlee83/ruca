//! Every test installation, settings file, release and profile is isolated.
//! A real package manager and the network are never consulted.
use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    time::Duration,
};

const GET: &str = "agentCliUpdate.consentGet";
const SET: &str = "agentCliUpdate.consentSet";
const PLAN: &str = "agentCliUpdate.autoPlan";
const RUN: &str = "agentCliUpdate.autoRun";
const HISTORY: &str = "agentCliUpdate.autoReceipts";
const RESULT: &str = "agentCliUpdate.autoResult";

struct Fixture {
    home: PathBuf,
    profile: PathBuf,
    launcher: PathBuf,
    versions: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let home = root.join("owner");
        let profile = root.join("profile");
        let launcher = home.join(".local/bin/claude");
        let versions = home.join(".local/share/claude/versions");
        for dir in [
            &profile,
            &versions,
            launcher.parent().unwrap(),
            &home.join(".claude"),
        ] {
            fs::create_dir_all(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        let script = r#"#!/bin/sh
set -eu
test "$#" = 1
test -z "${CLAUDE_CONFIG_DIR-}"
test -z "${ANTHROPIC_API_KEY-}"
case "$1" in
  --version)
    test "$DISABLE_AUTOUPDATER:$DISABLE_UPDATES:$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = "1:1:1"
    echo probe >> "$HOME/probes"
    if test -f "$HOME/ambiguous"; then echo "2.0.0 (Claude Code)"; fi
    printf '%s (Claude Code)\n' "${0##*/}" ;;
  update)
    test -z "${DISABLE_AUTOUPDATER-}${DISABLE_UPDATES-}${CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC-}"
    echo invoked >> "$HOME/runs"
    if test -f "$HOME/hold"; then
      i=0
      while test -f "$HOME/hold"; do
        i=$((i+1)); test "$i" -lt 200 || exit 21
        sleep 0.05
      done
    fi
    if test -f "$HOME/fail"; then echo PRIVATE_PROVIDER_OUTPUT >&2; exit 22; fi
    next=2.0.0
    if test -f "$HOME/overshoot"; then next=3.0.0; fi
    ln -sfn "$HOME/.local/share/claude/versions/$next" "$HOME/.local/bin/claude" ;;
  *) exit 23 ;;
esac
"#;
        for v in ["1.0.0", "2.0.0", "3.0.0"] {
            fs::write(versions.join(v), script)?;
            fs::set_permissions(versions.join(v), fs::Permissions::from_mode(0o700))?;
        }
        symlink(versions.join("1.0.0"), &launcher)?;
        Ok(Self {
            home,
            profile,
            launcher,
            versions,
            _tmp: temp,
        })
    }

    fn open(&self, write: bool, consent: bool, target: Option<&str>) -> Result<Arc<Service>> {
        let selected = vec![format!("claude={}", self.launcher.display())];
        let config = PolicyOptions {
            allow_agent_cli_consent: consent,
            allow_agent_cli_auto_update: target.map(str::to_owned),
        };
        let empty = vec![];
        let env = Environment {
            home: self.home.clone(),
            managed: self.home.join("managed"),
            fixture: true,
        };
        let service = Service::open_with(
            if write { &[] } else { &selected },
            if write { &selected } else { &[] },
            &self.profile,
            [&empty; 1],
            config,
            Some(env),
        )?
        .unwrap();
        service
            .releases
            .seed(Source::Claude("latest"), Version::new(2, 0, 0));
        Ok(service)
    }

    fn count(&self) -> usize {
        fs::read_to_string(self.home.join("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    async fn enabled(&self) -> Result<(Arc<Service>, Value)> {
        let service = self.open(true, true, Some("2.0.0"))?;
        let initial = service.policy_query(GET, &json!({})).await.unwrap();
        assert_eq!(initial["canAuto"], true);
        let choice = service
            .policy_query(
                SET,
                &json!({"mode":"auto","expectedRevision":initial["revision"]}),
            )
            .await
            .unwrap();
        Ok((service, choice["revision"].clone()))
    }
}

fn request(id: &str, revision: &Value) -> Value {
    json!({"agent":"claude","targetVersion":"2.0.0","requestId":id,"expectedRevision":revision})
}

#[tokio::test]
async fn consent_is_explicit_versioned_and_never_a_launch_permission_on_its_own() -> Result<()> {
    let f = Fixture::new()?;
    assert!(f.open(false, true, Some("2.0.0")).is_err());
    assert!(f.open(true, false, Some("2.0.0")).is_err());
    assert!(f.open(true, true, Some("2.0.0-preview")).is_err());
    let read = f.open(false, false, None)?;
    assert_eq!(
        read.policy_query(GET, &json!({})).await.unwrap_err(),
        DENIED
    );
    let service = f.open(false, true, None)?;
    let original = service.policy_query(GET, &json!({})).await.unwrap();
    assert_eq!(original["explicit"], false);
    assert_eq!(original["canAuto"], false);
    let set = json!({"mode":"off","expectedRevision":original["revision"]});
    let next = service.policy_query(SET, &set).await.unwrap();
    assert_ne!(next["revision"], original["revision"]);
    assert_eq!(service.policy_query(SET, &set).await.unwrap_err(), STALE);
    assert_eq!(
        service
            .policy_query(
                SET,
                &json!({"mode":"auto","expectedRevision":next["revision"]})
            )
            .await
            .unwrap_err(),
        DENIED
    );
    let other = f.open(false, true, None)?;
    assert_eq!(other.policy_query(GET, &json!({})).await.unwrap(), next);
    assert!(
        other
            .policy_query(PLAN, &json!({"agent":"claude"}))
            .await
            .unwrap()
            .is_null()
    );
    assert_eq!(
        other
            .policy_query(RUN, &request("forbidden", &next["revision"]))
            .await
            .unwrap_err(),
        DENIED
    );
    assert!(!f.home.join("probes").exists());
    assert_eq!(f.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_fixed_update_uses_one_durable_claim_across_clients_and_restarts() -> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let second = f.open(true, true, Some("2.0.0"))?;
    let plan = s
        .policy_query(PLAN, &json!({"agent":"claude"}))
        .await
        .unwrap();
    assert_eq!(plan["expectedRevision"], revision);
    assert_eq!(plan["targetVersion"], "2.0.0");
    assert_eq!(f.count(), 0);
    let mut events = s.subscribe();
    let input = request("install", &revision);
    // A second host arriving in preflight cannot reserve the first host's
    // ID as a deferred request before the durable claim.
    let lease = operation_lock(&f.profile)?;
    assert_eq!(
        second.policy_query(RUN, &input).await.unwrap_err().0,
        "agent_update_busy"
    );
    assert!(
        s.policy_query(RESULT, &json!({"requestId":"install"}))
            .await
            .unwrap()
            .is_null()
    );
    drop(lease);
    fs::write(f.home.join("hold"), "")?;
    let first = tokio::spawn({
        let s = s.clone();
        let p = input.clone();
        async move { s.policy_query(RUN, &p).await }
    });
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    while f.count() == 0 {
        ensure!(
            tokio::time::Instant::now() < until,
            "fixture did not launch"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pending = second
        .policy_query(RESULT, &json!({"requestId":"install"}))
        .await
        .unwrap();
    assert_eq!(pending["outcome"], "pending");
    assert_eq!(
        second.policy_query(RUN, &input).await.unwrap()["outcome"],
        "pending"
    );
    assert_eq!(
        second
            .policy_query(RUN, &request("overlap", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    assert_eq!(
        s.run(&json!({"agent":"claude"})).await.unwrap_err().0,
        "agent_update_busy"
    );
    let replay = tokio::spawn({
        let s = s.clone();
        let p = input.clone();
        async move { s.policy_query(RUN, &p).await }
    });
    fs::remove_file(f.home.join("hold"))?;
    let confirmed = first.await?.unwrap();
    assert_eq!(confirmed, replay.await?.unwrap());
    assert_eq!(confirmed["outcome"], "succeeded");
    assert_eq!(confirmed["previousVersion"], "1.0.0");
    assert_eq!(events.try_recv()?, "claude");
    assert!(events.try_recv().is_err());
    let history = s.policy_query(HISTORY, &Value::Null).await.unwrap();
    assert_eq!(history["receipts"].as_array().unwrap().len(), 2);
    assert!(!history.to_string().contains(f.home.to_str().unwrap()));
    assert!(!history.to_string().contains("PRIVATE"));
    drop(s);
    drop(second);
    let restarted = f.open(true, true, Some("2.0.0"))?;
    assert_eq!(
        restarted.policy_query(RUN, &input).await.unwrap(),
        confirmed
    );
    assert_eq!(
        restarted.policy_query(HISTORY, &Value::Null).await.unwrap(),
        history
    );
    let mut bad = input.clone();
    bad["expectedRevision"] = json!(Uuid::new_v4());
    assert_eq!(
        restarted.policy_query(RUN, &bad).await.unwrap_err(),
        CONFLICT
    );
    assert_eq!(f.count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_failed_release_allows_exactly_one_explicit_retry_and_never_accepts_an_overshoot()
-> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    fs::write(f.home.join("fail"), "")?;
    let first = request("original", &revision);
    let failed = s.policy_query(RUN, &first).await.unwrap();
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["failure"], "install");
    assert_eq!(failed["retryable"], true);
    assert!(!failed.to_string().contains("PRIVATE"));
    assert_eq!(s.policy_query(RUN, &first).await.unwrap(), failed);
    let mut retry = request("retry", &revision);
    retry["retryOfRequestId"] = json!("original");
    assert_eq!(
        s.policy_query(RUN, &retry).await.unwrap()["outcome"],
        "failed"
    );
    let mut double = retry.clone();
    double["requestId"] = json!("too-late");
    assert_eq!(
        s.policy_query(RUN, &double).await.unwrap()["outcome"],
        "manual"
    );
    double["requestId"] = json!("chained");
    double["retryOfRequestId"] = json!("retry");
    assert_eq!(
        s.policy_query(RUN, &double).await.unwrap()["outcome"],
        "manual"
    );
    assert_eq!(
        s.policy_query(RUN, &request("new-id", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    assert_eq!(
        s.policy_query(RESULT, &json!({"requestId":"original"}))
            .await
            .unwrap()["retryUsed"],
        true
    );
    assert_eq!(f.count(), 2);
    let other = Fixture::new()?;
    let (s, revision) = other.enabled().await?;
    fs::write(other.home.join("overshoot"), "")?;
    let mismatch = s
        .policy_query(RUN, &request("test", &revision))
        .await
        .unwrap();
    assert_eq!(mismatch["outcome"], "failed");
    assert_eq!(mismatch["failure"], "verification");
    assert_eq!(other.count(), 1);
    Ok(())
}

#[tokio::test]
async fn interrupted_claims_are_not_run_again_and_the_receipt_page_is_bounded() -> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let pending: AutoRequest = serde_json::from_value(request("lost", &revision))?;
    let ledger = &s.policy.as_ref().unwrap().ledger;
    assert!(matches!(
        ledger.admit(&pending, Some("1.0.0")).unwrap(),
        Admission::Launch
    ));
    drop(s);
    let restarted = f.open(true, true, Some("2.0.0"))?;
    let outcome = restarted
        .policy_query(RUN, &request("lost", &revision))
        .await
        .unwrap();
    assert_eq!(outcome["outcome"], "interrupted");
    assert_eq!(outcome["retryable"], false);
    let ledger = &restarted.policy.as_ref().unwrap().ledger;
    for n in 0..135 {
        let item: AutoRequest = serde_json::from_value(request(&format!("defer-{n}"), &revision))?;
        ledger.admit(&item, None).unwrap();
    }
    let history = restarted.policy_query(HISTORY, &Value::Null).await.unwrap();
    assert_eq!(history["receipts"].as_array().unwrap().len(), 128);
    assert_eq!(history["token"].as_str().unwrap().len(), 64);
    assert_eq!(
        restarted
            .policy_query(RUN, &request("lost", &revision))
            .await
            .unwrap(),
        outcome
    );
    assert_eq!(f.count(), 0);
    Ok(())
}

#[tokio::test]
async fn pending_retry_and_parent_stay_visible_and_a_changed_grant_cannot_revive_a_failure()
-> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let ledger = &s.policy.as_ref().unwrap().ledger;
    let original: AutoRequest = serde_json::from_value(request("original", &revision))?;
    let parent = original.request_id.clone();
    assert!(matches!(
        ledger.admit(&original, Some("1.0.0")).unwrap(),
        Admission::Launch
    ));
    ledger.settle(&original, Some("install")).unwrap();
    let mut retry = original.clone();
    retry.request_id = "retry".to_string();
    retry.retry_of_request_id = Some(parent.clone());
    assert!(matches!(
        ledger.admit(&retry, Some("1.0.0")).unwrap(),
        Admission::Launch
    ));
    for n in 0..130 {
        let item: AutoRequest =
            serde_json::from_value(request(&format!("blocked-{n}"), &revision))?;
        ledger.contended(&item).unwrap();
    }
    let page = ledger.history().unwrap();
    let entries = page["receipts"].as_array().unwrap();
    assert_eq!(entries.len(), 128);
    assert_eq!(entries[0]["requestId"], "original");
    assert_eq!(entries[0]["pendingRetry"], true);
    assert_eq!(entries[1]["requestId"], "retry");
    assert_eq!(entries[1]["outcome"], "pending");
    ledger.settle(&retry, Some("install")).unwrap();
    let newer = f.open(true, true, Some("3.0.0"))?;
    let offer = newer.policy_query(GET, &json!({})).await.unwrap();
    let fresh = newer
        .policy_query(
            SET,
            &json!({"mode":"auto","expectedRevision":offer["revision"]}),
        )
        .await
        .unwrap();
    newer
        .releases
        .seed(Source::Claude("latest"), Version::new(3, 0, 0));
    let mut higher = request("upgrade", &fresh["revision"]);
    higher["targetVersion"] = json!("3.0.0");
    assert_eq!(
        newer.policy_query(RUN, &higher).await.unwrap()["outcome"],
        "deferred"
    );
    assert_eq!(f.count(), 0);

    let g = Fixture::new()?;
    let (service, initial) = g.enabled().await?;
    let ledger = &service.policy.as_ref().unwrap().ledger;
    let first: AutoRequest = serde_json::from_value(request("parent", &initial))?;
    assert!(matches!(
        ledger.admit(&first, Some("1.0.0")).unwrap(),
        Admission::Launch
    ));
    ledger.settle(&first, Some("install")).unwrap();
    let changed = service
        .policy_query(SET, &json!({"mode":"auto","expectedRevision":initial}))
        .await
        .unwrap();
    let mut replay = request("changed", &changed["revision"]);
    replay["retryOfRequestId"] = json!("parent");
    assert_eq!(
        service.policy_query(RUN, &replay).await.unwrap()["outcome"],
        "manual"
    );
    assert_eq!(ledger.result("parent").unwrap()["retryable"], false);
    assert_eq!(g.count(), 0);
    Ok(())
}

#[tokio::test]
async fn stale_settings_unverified_targets_and_replaced_programs_do_not_start_an_update()
-> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let mut extra = request("bad", &revision);
    extra["args"] = json!(["arbitrary"]);
    assert_eq!(s.policy_query(RUN, &extra).await.unwrap_err(), INVALID);
    let mut wrong = request("wrong", &revision);
    wrong["targetVersion"] = json!("2.0.1");
    assert_eq!(s.policy_query(RUN, &wrong).await.unwrap_err(), DENIED);
    fs::write(
        f.home.join(".claude/settings.json"),
        r#"{"autoUpdates":false}"#,
    )?;
    assert!(
        s.policy_query(PLAN, &json!({"agent":"claude"}))
            .await
            .unwrap()
            .is_null()
    );
    assert_eq!(
        s.policy_query(RUN, &request("disabled", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    fs::remove_file(f.home.join(".claude/settings.json"))?;
    s.releases
        .seed(Source::Claude("latest"), Version::new(2, 1, 0));
    assert!(
        s.policy_query(PLAN, &json!({"agent":"claude"}))
            .await
            .unwrap()
            .is_null()
    );
    let off = s
        .policy_query(SET, &json!({"mode":"off","expectedRevision":revision}))
        .await
        .unwrap();
    assert_eq!(
        s.policy_query(RUN, &request("stale", &revision))
            .await
            .unwrap_err(),
        STALE
    );
    let on = s
        .policy_query(
            SET,
            &json!({"mode":"auto","expectedRevision":off["revision"]}),
        )
        .await
        .unwrap();
    s.releases
        .seed(Source::Claude("latest"), Version::new(2, 0, 0));
    let path = f.versions.join("1.0.0");
    let replacement = f.versions.join("other");
    fs::copy(&path, &replacement)?;
    fs::rename(replacement, path)?;
    assert_eq!(
        s.policy_query(RUN, &request("swapped", &on["revision"]))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    assert_eq!(f.count(), 0);
    Ok(())
}

#[tokio::test]
async fn changed_release_or_executable_requires_reviewing_a_different_revision() -> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let other = f.open(true, true, Some("3.0.0"))?;
    let replacement = other.policy_query(GET, &json!({})).await.unwrap();
    assert_eq!(replacement["stored"], "auto");
    assert_eq!(replacement["effective"], "off");
    assert_eq!(replacement["installedVersion"], "1.0.0");
    assert_eq!(replacement["targetVersion"], "3.0.0");
    assert_ne!(replacement["revision"], revision);
    let old = json!({"mode":"auto","expectedRevision":revision});
    assert_eq!(other.policy_query(SET, &old).await.unwrap_err(), STALE);
    // Merely opening another host cannot overwrite an existing grant.
    assert_eq!(
        s.policy_query(GET, &json!({})).await.unwrap()["revision"],
        revision
    );
    let binary = f.versions.join("1.0.0");
    let copied = f.versions.join("replaced");
    fs::copy(&binary, &copied)?;
    fs::rename(copied, binary)?;
    let current = f.open(true, true, Some("2.0.0"))?;
    let second = f.open(true, true, Some("2.0.0"))?;
    let fresh = current.policy_query(GET, &json!({})).await.unwrap();
    assert_ne!(fresh["revision"], revision);
    assert_ne!(fresh["revision"], replacement["revision"]);
    assert_eq!(current.policy_query(SET, &old).await.unwrap_err(), STALE);
    let change = json!({"mode":"auto","expectedRevision":fresh["revision"]});
    let off = json!({"mode":"off","expectedRevision":fresh["revision"]});
    let (a, b) = tokio::join!(
        current.policy_query(SET, &change),
        second.policy_query(SET, &off)
    );
    assert!(matches!((&a, &b), (Ok(_), Err(_)) | (Err(_), Ok(_))));
    assert_eq!(a.err().or(b.err()), Some(STALE));
    assert!(!f.home.join("probes").exists());
    assert_eq!(f.count(), 0);
    Ok(())
}

#[tokio::test]
async fn release_change_between_plan_and_run_defers_the_approved_update() -> Result<()> {
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let source = Source::Claude("latest");
    let plan = s
        .policy_query(PLAN, &json!({"agent":"claude"}))
        .await
        .unwrap();
    assert_eq!(plan["targetVersion"], "2.0.0");
    s.releases.seed(source, Version::new(2, 1, 0));
    // A routine release display still sees the previously fetched version.
    assert_eq!(s.releases.latest(source).await, Some(Version::new(2, 0, 0)));
    let result = s
        .policy_query(RUN, &request("channel-moved", &revision))
        .await
        .unwrap();
    assert_eq!(result["outcome"], "deferred");
    assert_eq!(f.count(), 0);
    assert_eq!(s.releases.latest(source).await, Some(Version::new(2, 1, 0)));
    Ok(())
}

#[tokio::test]
async fn active_chat_managed_settings_and_failed_release_refresh_block_automatic_work() -> Result<()>
{
    let f = Fixture::new()?;
    let (s, revision) = f.enabled().await?;
    let chat = ruca_sessions::Store::at(&f.profile)?
        .chats()?
        .create(&f.home, ruca_sessions::chat::Provider::Claude)?;
    let db = rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3"))?;
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'fixture','running',1)",
        [chat.to_string(), Uuid::new_v4().to_string()],
    )?;
    let p = json!({"agent":"claude"});
    assert!(s.policy_query(PLAN, &p).await.unwrap().is_null());
    assert_eq!(
        s.policy_query(RUN, &request("busy", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    db.execute("UPDATE turns SET state='done'", [])?;
    let managed = f.home.join("managed/managed-settings.d");
    fs::create_dir_all(&managed)?;
    assert!(s.policy_query(PLAN, &p).await.unwrap().is_null());
    fs::remove_dir(&managed)?;
    let settings = f.home.join(".claude/settings.local.json");
    for data in [
        "{",
        r#"{"env":{"DISABLE_AUTOUPDATER":"1"}}"#,
        r#"{"minimumVersion":"1.5.0"}"#,
    ] {
        fs::write(&settings, data)?;
        assert!(s.policy_query(PLAN, &p).await.unwrap().is_null());
    }
    fs::remove_file(settings)?;
    assert!(!f.home.join("probes").exists());
    fs::write(f.home.join("ambiguous"), "")?;
    assert!(s.policy_query(PLAN, &p).await.unwrap().is_null());
    fs::remove_file(f.home.join("ambiguous"))?;
    assert_eq!(
        s.policy_query(PLAN, &p).await.unwrap()["expectedRevision"],
        revision
    );
    let source = Source::Claude("latest");
    s.releases.offline(source);
    assert!(s.policy_query(PLAN, &p).await.unwrap().is_null());
    assert_eq!(s.releases.latest(source).await, Some(Version::new(2, 0, 0)));
    assert_eq!(
        s.policy_query(RUN, &request("stale", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    s.releases.seed(source, Version::new(2, 0, 0));
    assert_eq!(
        s.policy_query(RUN, &request("busy", &revision))
            .await
            .unwrap()["outcome"],
        "deferred"
    );
    assert_eq!(f.count(), 0);
    Ok(())
}
