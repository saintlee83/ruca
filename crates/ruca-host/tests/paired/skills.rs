use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use ruca_remote::{
    RuntimeRequest,
    skills::{Action, Request},
};
use ruca_workspace::managed_skills::Package;
use serde_json::json;

fn bundle(root: &Path, version: u8) -> Result<String> {
    fs::create_dir(root)?;
    fs::write(
        root.join("SKILL.md"),
        "---\nname: notes\ndescription: Prepare release notes\n---\nRead data.bin.",
    )?;
    fs::write(root.join("data.bin"), vec![version; 430_000])?;
    Ok(Package::read(root)?.hash().to_owned())
}

#[tokio::test]
async fn reviewed_skill_transfers_are_scoped_and_leave_edited_files_intact() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::new(profile.clone());
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    let src = tmp.path().join("v1");
    let next = tmp.path().join("v2");
    let old = bundle(&src, 1)?;
    let new = bundle(&next, 2)?;
    let link = profile.join("link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--share-managed-skills")
        .arg(&work)
        .arg("--share-skill-bundle")
        .arg(&work)
        .arg(&old)
        .arg("--install-skill")
        .arg(&work)
        .arg(&old)
        .arg("--update-skill")
        .arg(&work)
        .arg(&old)
        .arg(&new)
        .arg("--remove-skill")
        .arg(&work)
        .arg(&new);
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, None, &[])?;
    let request = |action| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Skills(Box::new(Request {
                worktree: work.to_str().unwrap().into(),
                action,
            })),
        )
    };
    let first = |preview| Action::Push {
        path: src.clone(),
        hash: old.clone(),
        expected: None,
        preview,
    };
    let update = || Action::Push {
        path: next.clone(),
        hash: new.clone(),
        expected: Some(old.clone()),
        preview: false,
    };
    let preview = request(first(true)).await?;
    assert_eq!(preview["result"]["bundle"]["sha256"], old, "{preview}");
    assert!(!work.join(".agents").exists());
    assert_eq!(request(first(false)).await?["result"]["changed"], true);
    assert_eq!(request(first(false)).await?["result"]["changed"], false);
    let installed = work.join(".agents/skills/notes");
    let asset = installed.join("data.bin");
    assert_eq!(fs::read(&asset)?, vec![1; 430_000]);
    let listed = request(Action::List).await?;
    assert_eq!(listed["result"]["installs"][0]["hash"], old);
    assert!(listed["result"]["installs"][0].get("path").is_none());
    assert_eq!(
        request(Action::Inspect {
            name: "notes".into()
        })
        .await?["result"]["sha256"],
        old
    );
    let output = tmp.path().join("exported");
    let pull = |hash: String| Action::Pull {
        name: "notes".into(),
        hash,
        output: output.clone(),
    };
    assert_eq!(request(pull(old.clone())).await?["ok"], true);
    assert_eq!(Package::read(&output)?.hash(), old);
    assert!(!output.join(".ruca-managed-skill-v1").exists());
    assert!(request(pull(old.clone())).await.is_err());
    fs::write(&asset, b"owner edits")?;
    let preview_update = Action::Push {
        path: next.clone(),
        hash: new.clone(),
        expected: Some(old.clone()),
        preview: true,
    };
    assert_eq!(
        request(preview_update).await?["error"]["code"],
        "skill_changed"
    );
    assert_eq!(request(update()).await?["error"]["code"], "skill_changed");
    assert_eq!(fs::read(&asset)?, b"owner edits");
    fs::write(&asset, vec![1; 430_000])?;
    assert_eq!(request(update()).await?["result"]["changed"], true);
    assert_eq!(fs::read(&asset)?, vec![2; 430_000]);
    assert_eq!(
        request(pull(new.clone())).await?["error"]["code"],
        "permission_denied"
    );
    let remove = |preview| Action::Remove {
        name: "notes".into(),
        expected: new.clone(),
        preview,
    };
    assert_eq!(request(remove(true)).await?["result"]["sha256"], new);
    assert!(asset.is_file());
    fs::write(&asset, b"owner edits again")?;
    assert_eq!(
        request(remove(false)).await?["error"]["code"],
        "skill_changed"
    );
    assert_eq!(fs::read(&asset)?, b"owner edits again");
    fs::write(&asset, vec![2; 430_000])?;
    assert_eq!(request(remove(false)).await?["result"]["removed"], true);
    assert!(!installed.exists());
    Ok(())
}

#[tokio::test]
async fn uploads_require_the_same_connection_exact_content_and_a_live_registration() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::new(profile.clone());
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    let src = tmp.path().join("source");
    let hash = bundle(&src, 42)?;
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--install-skill").arg(&work).arg(&hash);
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let begin = "skills.beginUpload";
    let chunk = "skills.uploadChunk";
    let mut bytes = Package::read(&src)?.encode();
    let p = json!({"worktree":work,"hash":hash,"total":bytes.len()});
    assert_eq!(
        phone.call(begin, p.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("skills.listManagedInstalls", json!({"worktree":work}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = p.clone();
    wrong["hash"] = json!(format!("sha256:{}", "a".repeat(64)));
    assert_eq!(
        a.call(begin, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let id = a.call(begin, p.clone()).await?["result"]["uploadId"].clone();
    let selected = json!({"worktree":work,"uploadId":id});
    assert_eq!(
        b.call("skills.cancelUpload", selected.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("skills.installBundle", selected.clone()).await?["error"]["code"],
        "skill_upload_incomplete"
    );
    *bytes.last_mut().unwrap() = 0;
    for (i, data) in bytes.chunks(128 * 1024).enumerate() {
        let part =
            json!({"worktree":work,"uploadId":id,"offset":i*128*1024,"data":STANDARD.encode(data)});
        let sent = a.call(chunk, part.clone()).await?;
        assert_eq!(sent["ok"], true);
        assert_eq!(a.call(chunk, part).await?["result"], sent["result"]);
    }
    assert_eq!(
        a.call("skills.commitUpload", selected.clone()).await?["error"]["code"],
        "skill_changed"
    );
    assert_eq!(
        a.call("skills.cancelUpload", selected).await?["result"]["canceled"],
        true
    );
    assert!(!work.join(".agents").exists());
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        a.call(begin, p).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
