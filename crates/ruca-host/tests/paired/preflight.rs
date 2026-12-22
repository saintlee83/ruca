#[cfg(unix)]
#[path = "preflight/models.rs"]
mod models;
use super::{peer::Peer, *};
use serde_json::json;

#[tokio::test]
async fn installation_checks_do_not_imply_login_probes() -> Result<()> {
    let dir = tempdir()?;
    let profile = dir.path().join("profile");
    fs::create_dir(&profile)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-diagnostics");
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "preflight.check";
    let result = peer.call(method, json!({})).await?["result"].clone();
    assert_eq!(result["git"]["installed"], true);
    assert!(result["gh"]["authenticated"].is_null());
    assert!(result["glab"]["authenticated"].is_null());
    assert_eq!(
        peer.call("gitlab.diagnoseAuth", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, json!({"force":"yes"})).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        phone.call(method, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn approved_forge_probes_cache_only_the_exit_status_and_refuse_replaced_helpers() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let profile = dir.path().join("profile");
    fs::create_dir(&profile)?;
    let link = profile.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-diagnostics");
    for (program, host, status) in [("gh", "github.com", 0), ("glab", "gitlab.com", 1)] {
        let path = dir.path().join(program);
        fs::write(
            &path,
            format!(
                "#!/bin/sh\ntest \"$*\" = 'auth status --hostname {host}' || exit 2\necho run >> {program}-calls\necho PRIVATE_FIXTURE\necho PRIVATE_FIXTURE >&2\nexit {status}\n"
            ),
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        command
            .arg(if program == "gh" {
                "--check-github-auth"
            } else {
                "--check-gitlab-auth"
            })
            .arg(path);
    }
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let method = "preflight.check";
    for force in [false, false, true] {
        let status = peer.call(method, json!({"force":force})).await?;
        assert_eq!(status["result"]["gh"]["authenticated"], true, "{status}");
        assert_eq!(status["result"]["glab"]["authenticated"], false);
        assert!(!status.to_string().contains("PRIVATE_FIXTURE"));
    }
    for tool in ["gh", "glab"] {
        assert_eq!(
            fs::read_to_string(profile.join(format!("{tool}-calls")))?,
            "run\nrun\n"
        );
    }
    let gl = peer.call("gitlab.diagnoseAuth", json!({})).await?;
    assert_eq!(gl["result"]["authenticated"], false);
    assert!(!gl.to_string().contains("PRIVATE_FIXTURE"));
    fs::write(dir.path().join("gh"), "#!/bin/sh\nexit 0\n")?;
    assert_eq!(
        peer.call(method, json!({"force":true})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
