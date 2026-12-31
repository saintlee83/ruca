use super::*;
use crate::desktop;
use ruca_workspace::ProjectKind;

#[test]
fn only_explicit_https_without_credentials_or_local_origins_is_reviewable() {
    for raw in [
        "file:///tmp/private",
        "/tmp/file",
        "C:\\work",
        "javascript:alert(1)",
        "data:text/html,test",
        "http://localhost:3000",
        "//example.invalid/path",
        "ruca-file://workspace/home",
        "https://RUCA-FILE.workspace./page",
        "https://ruca-file.workspace:443/a",
        "https:///example.invalid",
        "https://name@example.invalid",
        "https://name:password@example.invalid",
        "https://@example.invalid",
        "https://x.invalid\\@example.invalid",
        "https://example.invalid/%0a",
        "https://example.invalid/path\n",
        "https://example.invalid/?access_token=hidden",
        "https://example.invalid/?%74oken=hidden",
        "https://example.invalid/#password=hidden",
        "https://example.invalid/%E2%80%AE",
        &format!("https://example.invalid/{}", "x".repeat(4096)),
    ] {
        assert_eq!(address(raw), Err(BAD_ADDRESS));
    }
    assert_eq!(
        address("https://EXAMPLE.invalid:443/docs?q=1#part")
            .unwrap()
            .as_str(),
        "https://example.invalid/docs?q=1#part"
    );
    assert!(
        address("https://예시.invalid/파일")
            .unwrap()
            .host_str()
            .unwrap()
            .starts_with("xn--")
    );
}

#[test]
fn a_live_permit_checks_the_window_deadline_registration_and_checkout() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let worktree = root.path().join("work");
    fs::create_dir(&worktree)?;
    let store = Store::new(root.path().join("profile"));
    let project = store.add_as(&worktree, ProjectKind::Folder)?;
    store.grant_repo_settings(&project)?;
    let directory = control::open_directory(&worktree)?;
    let issue = || {
        Permit::issue(
            &store,
            &project,
            &project.path,
            &directory,
            Uuid::new_v4(),
            Some("https://private.invalid/path".into()),
        )
    };
    assert!(issue().is_err(), "a closed desktop must stay closed");
    let (requests, lock) = desktop::prepare(store.profile_dir())?;
    lock.lock()?;
    let before = SystemTime::now();
    let (permit, mut proposal) = issue()?;
    let receiver = permit.receiver();
    assert!(proposal.remaining(before).is_some());
    assert!(
        proposal
            .remaining(proposal.issued + Duration::from_secs(1))
            .is_none()
    );
    assert!(proposal.connected(&requests));
    assert!(
        !format!(
            "{:?}",
            desktop::Command::ReviewBrowser(Box::new(proposal.clone()))
        )
        .contains("private.invalid")
    );
    drop(proposal.verify(&store)?);
    let issued = proposal.issued;
    proposal.issued = issued - TTL;
    assert!(proposal.verify(&store).is_err());
    proposal.issued = issued + TTL;
    assert!(proposal.verify(&store).is_err());
    proposal.issued = issued;
    store.remove(&worktree)?;
    store.add_as(&worktree, ProjectKind::Folder)?;
    store.grant_repo_settings(&project)?;
    assert!(proposal.verify(&store).is_err());
    proposal.finish(&requests, Decision::Invalidated)?;
    assert!(proposal.finish(&requests, Decision::Opened).is_err());
    assert_eq!(receiver.wait()?, Decision::Invalidated);
    drop(permit);
    assert!(!proposal.connected(&requests));
    assert!(proposal.finish(&requests, Decision::Opened).is_err());
    assert_eq!(fs::read_dir(requests)?.count(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn replacing_the_same_named_directory_and_losing_the_host_both_retire_review() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let store = Store::new(temp.path().join("profile"));
    let project = store.add_as(&root, ProjectKind::Folder)?;
    store.grant_repo_settings(&project)?;
    let (_, lock) = desktop::prepare(store.profile_dir())?;
    lock.lock()?;
    let (permit, proposal) = Permit::issue(
        &store,
        &project,
        &project.path,
        &control::open_directory(&root)?,
        Uuid::new_v4(),
        None,
    )?;
    drop(proposal.verify(&store)?);
    fs::rename(&root, temp.path().join("old"))?;
    fs::create_dir(&root)?;
    assert!(proposal.verify(&store).is_err());
    let receiver = permit.receiver();
    drop(permit);
    assert_eq!(receiver.wait()?, Decision::Invalidated);
    Ok(())
}
