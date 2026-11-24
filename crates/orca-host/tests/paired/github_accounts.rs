use super::{peer::Peer, *};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn github_cli_inventory_and_binding_are_scoped_to_the_granted_origin() -> Result<()> {
    let area = tempdir()?;
    let repo = area.path().join("repo");
    let profile = area.path().join("profile");
    fs::create_dir(&profile)?;
    let git = git2::Repository::init(&repo)?;
    git.remote("origin", "git@github.com:owner/repo.git")?;
    Store::new(profile.clone()).add_as(&repo, ProjectKind::Git)?;
    let gh = area.path().join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
  'auth token --help') echo 'gh auth token --user string' ;;
  'auth status --hostname github.com')
    test "$GH_TOKEN" = fixture || exit 4
    cat <<'STATUS'
github.com
  ✓ Logged in to github.com account Maintainer (keyring)
  - Active account: true
  - Token: never-publish-this
  - Token scopes: 'repo', 'read:org'
  ✓ Logged in to github.com account Build (GH_TOKEN)
  ✓ Logged in to other.invalid account Invisible (keyring)
STATUS
    ;;
  'auth token --hostname github.com --user Maintainer') test -z "$GH_TOKEN" || exit 5; echo never-publish-this ;;
  *) exit 9 ;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))?;
    let link = profile.join("runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-github-accounts")
        .arg(&repo)
        .arg("github.com")
        .arg(&gh)
        .env("GH_TOKEN", "fixture");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut client = Peer::open(&link).await?;
    let info = "github.listBindableAccounts";
    let validate = "github.validateAccountBinding";
    let view = client
        .call(info, json!({"repo":repo,"refreshCapability":true}))
        .await?;
    let rows = &view["result"]["accounts"];
    assert_eq!(view["result"]["capability"], "supported", "{view}");
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["scopes"], json!(["repo", "read:org"]));
    assert_eq!(rows[1]["envToken"], "GH_TOKEN");
    assert!(!view.to_string().contains("never-publish") && !view.to_string().contains("Invisible"));
    let check = |host, user| json!({"host":host,"user":user,"repo":repo});
    assert_eq!(
        client
            .call(validate, check("GITHUB.COM", "maintainer"))
            .await?["result"],
        json!({"ok":true,"binding":{"host":"github.com","user":"Maintainer"}})
    );
    assert_eq!(
        client.call(validate, check("github.com", "Build")).await?["result"]["error"],
        "gh_bound_account_not_keyring"
    );
    assert_eq!(
        client
            .call(validate, check("other.invalid", "Maintainer"))
            .await?["result"]["error"],
        "gh_bound_account_unavailable"
    );
    git.remote_set_url("origin", "git@github.com:owner/other.git")?;
    assert_eq!(
        client.call(info, json!({"repo":repo})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
