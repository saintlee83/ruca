use super::*;
use std::{cell::Cell, fs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Race {
    None,
    ClaimedLock,
    SameHeadReplaced,
    SelectOriginal,
    OriginalRefChanged,
    DestinationChanged,
    LockReplacedAfterLogRemoval,
    OwnerLogAfterLogRemoval,
}

// Inject writer actions at the existing worktree-inspection boundary so a
// regression cannot pass just because the other writer was scheduled late.
fn exercise(race: Race) -> anyhow::Result<()> {
    const OLD: &str = "coral";
    const NEW: &str = "repair-toolbar";
    const OWNER: &str = "another writer";
    let tmp = tempfile::tempdir()?;
    let mut opts = git2::RepositoryInitOptions::new();
    opts.external_template(false).initial_head(OLD);
    let repo = Repository::init_opts(tmp.path(), &opts)?;
    let sig = git2::Signature::now("Ruca fixture", "test@example.invalid")?;
    let empty = repo.find_tree(repo.treebuilder(None)?.write()?)?;
    let oid = repo.commit(None, &sig, &sig, "fixture", &empty, &[])?;
    let tip = format!("{oid}\n");
    let next = format!("ref: refs/heads/{NEW}\n");
    let original = format!("ref: refs/heads/{OLD}\n");
    let log = format!(
        "{} {oid} Test <test@example.invalid> 1 +0000\tfixture\n",
        "0".repeat(40)
    );
    let renamed = format!("{log}{oid} {oid} Test <test@example.invalid> 2 +0000\trename\n");
    fs::create_dir_all(repo.path().join("logs/refs/heads"))?;
    let admin = Dir::open_ambient_dir(repo.path(), cap_std::ambient_authority())?;
    let heads = admin.open_dir("refs/heads")?;
    let logs = admin.open_dir("logs/refs/heads")?;
    heads.write(OLD, &tip)?;
    logs.write(OLD, &log)?;
    let old_ref = Original::read(&heads, OLD, 256).unwrap();
    let old_log = Original::read(&logs, OLD, LOG_LIMIT).unwrap();
    let mut new_log = Added::new(&logs, NEW, &renamed, &old_log.id, || Ok(())).unwrap();
    let mut new_ref = Added::new(&heads, NEW, &tip, &old_ref.id, || Ok(())).unwrap();
    new_log.keep = true;
    new_ref.keep = true;
    let mut staged = GitLock::acquire(&admin, "HEAD.lock".into(), BUSY).unwrap();
    staged.file.write_all(next.as_bytes())?;
    let head = Original {
        dir: &admin,
        name: "HEAD",
        id: Handle::from_file(staged.file.try_clone()?.into_std())?,
        text: next.clone(),
    };
    staged.publish("HEAD").unwrap();
    match race {
        Race::ClaimedLock => admin.write("HEAD.lock", OWNER)?,
        Race::SameHeadReplaced => {
            admin.rename("HEAD", &admin, "our-head")?;
            admin.write("HEAD", &next)?;
        }
        _ => {}
    }
    let turn = Cell::new(0);
    let inspect = || {
        // No normal Git writer can take HEAD while the cleanup is running.
        assert!(GitLock::acquire(&admin, "HEAD.lock".into(), BUSY).is_err());
        turn.set(turn.get() + 1);
        match (race, turn.get()) {
            (Race::SelectOriginal, 1) => admin.write("HEAD", &original).unwrap(),
            (Race::OriginalRefChanged, 1) => heads.write(OLD, OWNER).unwrap(),
            (Race::DestinationChanged, 1) => heads.write(NEW, OWNER).unwrap(),
            (Race::LockReplacedAfterLogRemoval, 2) => {
                assert!(missing(&logs, OLD));
                admin.remove_file("HEAD.lock").unwrap();
                admin.write("HEAD.lock", OWNER).unwrap();
            }
            (Race::OwnerLogAfterLogRemoval, 2) => {
                assert!(missing(&logs, OLD));
                logs.write(OLD, OWNER).unwrap();
            }
            _ => {}
        }
        Ok(())
    };
    let result = retire_original(
        &head,
        &old_ref,
        &old_log,
        &new_ref,
        &new_log,
        inspect,
        || Ok(()),
    );
    assert_eq!(
        admin.read_to_string("HEAD")?,
        if race == Race::SelectOriginal {
            &original
        } else {
            &next
        }
        .as_str()
    );
    if race == Race::None {
        assert_eq!(result, Ok(()));
        assert!(missing(&heads, OLD) && missing(&logs, OLD));
    } else {
        assert_eq!(result, Err(Block::Interrupted), "{race:?}");
        assert_eq!(
            heads.read_to_string(OLD)?,
            if race == Race::OriginalRefChanged {
                OWNER
            } else {
                tip.as_str()
            }
        );
        assert_eq!(
            logs.read_to_string(OLD)?,
            if race == Race::OwnerLogAfterLogRemoval {
                OWNER
            } else {
                log.as_str()
            }
        );
    }
    assert_eq!(
        heads.read_to_string(NEW)?,
        if race == Race::DestinationChanged {
            OWNER
        } else {
            tip.as_str()
        }
    );
    assert_eq!(logs.read_to_string(NEW)?, renamed);
    if matches!(race, Race::ClaimedLock | Race::LockReplacedAfterLogRemoval) {
        assert_eq!(admin.read_to_string("HEAD.lock")?, OWNER);
    } else {
        assert!(missing(&admin, "HEAD.lock"));
    }
    for dir in [&heads, &logs] {
        for entry in dir.entries()? {
            let name = entry?.file_name();
            assert!(
                name == OLD || name == NEW,
                "unexpected staging entry: {name:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn auto_name_reacquires_head_and_preserves_both_refs_if_a_writer_won() -> anyhow::Result<()> {
    for race in [
        Race::None,
        Race::ClaimedLock,
        Race::SameHeadReplaced,
        Race::SelectOriginal,
    ] {
        exercise(race)?;
    }
    Ok(())
}

#[test]
fn auto_name_rechecks_each_ref_and_restores_only_an_absent_log_on_interruption()
-> anyhow::Result<()> {
    for race in [
        Race::OriginalRefChanged,
        Race::DestinationChanged,
        Race::LockReplacedAfterLogRemoval,
        Race::OwnerLogAfterLogRemoval,
    ] {
        exercise(race)?;
    }
    Ok(())
}

#[test]
fn auto_name_recognizes_slashes_in_remote_names_without_conflating_nested_branches()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut opts = git2::RepositoryInitOptions::new();
    opts.external_template(false).initial_head("coral");
    let repo = Repository::init_opts(tmp.path(), &opts)?;
    let sig = git2::Signature::now("Ruca fixture", "test@example.invalid")?;
    let tree = repo.find_tree(repo.treebuilder(None)?.write()?)?;
    let oid = repo.commit(None, &sig, &sig, "fixture", &tree, &[])?;
    repo.config()?
        .set_str("remote.team/origin.url", "../fixture")?;
    repo.reference(
        "refs/remotes/team/origin/feature/coral",
        oid,
        false,
        "fixture",
    )?;
    assert_eq!(no_tracking(&repo, "coral", Some("repair-toolbar")), Ok(()));
    repo.reference("refs/remotes/team/origin/coral", oid, false, "fixture")?;
    assert_eq!(no_tracking(&repo, "coral", None), Err(Block::Published));
    assert_eq!(
        no_tracking(&repo, "another", Some("coral")),
        Err(Block::Collision)
    );
    Ok(())
}
