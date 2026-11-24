use super::{peer::Peer, *};
use orca_transport::offer::ParsedOffer;
use serde_json::json;
const READ: &str = "workspaceCleanup.codexHistoryDiskUsage";
const RELEASE: &str = "workspaceCleanup.releaseCodexHistoryDiskUsage";

#[tokio::test]
async fn codex_history_usage_is_aggregate_cached_and_revalidates_the_exact_selected_home()
-> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().canonicalize()?.join("selected");
    fs::create_dir_all(root.join("sessions"))?;
    fs::write(
        root.join("sessions/rollout-private-content.jsonl"),
        b"private transcript",
    )?;
    fs::write(root.join("sessions/anything-else"), b"private metadata")?;
    let profile_dir = tempdir()?;
    let profile = profile_dir.path();
    let runtime = profile.join("link");
    let mobile = profile.join("mobile");
    let _host = start(
        profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[("--share-codex-history-usage", &root)],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let reply = peer.call(READ, json!({})).await?;
    let usage = &reply["result"];
    assert_eq!(usage.as_object().unwrap().len(), 3);
    assert_eq!(usage["rollouts"], 1);
    assert!(usage["bytes"].is_u64());
    assert_eq!(usage["complete"], true);
    fs::write(root.join("sessions/rollout-another.jsonl"), "also private")?;
    assert_eq!(
        &peer.call(READ, json!({"consumerId":"settings"})).await?["result"],
        usage
    );
    assert_eq!(
        peer.call(RELEASE, json!({"consumerId":"settings"})).await?["result"],
        json!({"released":true})
    );
    assert!(root.join("sessions/rollout-another.jsonl").is_file());
    for (method, params) in [
        (READ, json!({"home":"elsewhere"})),
        (RELEASE, json!({})),
        (READ, json!({"consumerId":"🦀".repeat(65)})),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    for method in [READ, RELEASE] {
        assert_eq!(
            device
                .call(method, json!({"consumerId":"settings"}))
                .await?["error"]["code"],
            "permission_denied"
        );
    }
    let second_profile = tempdir()?;
    let other_profile = second_profile.path();
    let other_link = other_profile.join("link");
    let _other = start(other_profile, "127.0.0.1:0", &other_link, None, false, &[])?;
    assert_eq!(
        Peer::open(&other_link).await?.call(READ, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    #[cfg(unix)]
    {
        let moved = tmp.path().join("moved");
        fs::rename(&root, &moved)?;
        fs::create_dir(&root)?;
        assert_eq!(
            peer.call(READ, json!({})).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_dir(&root)?;
        std::os::unix::fs::symlink(&moved, &root)?;
        assert_eq!(
            peer.call(READ, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
