//! The row and the dialog over a real temporary repository. No terminal or agent is started.
use super::super::force_delete::tests::{Window, git, press, record_run, says, until, window};
use super::*;
use egui_kittest::kittest::{NodeT, Queryable};

const ROW: &str = "topic, missing workspace of repo";
const DROP: &str = "Drop registration";

/// Takes the folder of `topic` away and opens the question about it.
fn ask(h: &mut Window, topic: &Path) -> io::Result<()> {
    std::fs::rename(topic, topic.with_file_name("aside"))?;
    h.state_mut().next = Some(Navigation::Refresh);
    until(h, |h| h.query_by_label(ROW).is_some());
    // It is no workspace, for Jump, the shortcuts and all else that goes through these.
    assert_eq!(h.state().workspaces.len(), 1);
    assert!(h.state().card_order.iter().all(|(_, path)| path != topic));
    press(h, ROW);
    until(h, |h| {
        h.query_by_label(DROP)
            .is_some_and(|button| !NodeT::accesskit_node(&button).is_disabled())
    });
    Ok(())
}

#[test]
fn a_worktree_without_its_folder_is_listed_and_dropped_once_that_is_confirmed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    std::fs::write(topic.path.join("new"), "x")?;
    git(&topic.path, &["add", "new"])?;
    ask(&mut h, &topic.path)?;
    assert!(says(&h, "Drop the missing workspace topic?"));
    assert!(says(&h, &topic.path.display().to_string()));
    assert!(says(&h, "Ruca cannot tell which"));
    assert!(says(&h, "The staged changes in 1 file: new"));
    assert!(says(
        &h,
        "its name, notes, links, review notes and open tabs"
    ));
    assert!(says(&h, "The branch topic stays"));

    let project = h.state().project.clone().unwrap();
    let missing = |h: &Window| -> io::Result<usize> {
        let (_, _, left_out) = h.state().store.checkouts(&project)?;
        Ok(left_out.missing.len())
    };
    h.key_press(egui::Key::Escape);
    until(&mut h, |h| h.state().prompt.is_none());
    assert_eq!(missing(&h)?, 1);

    press(&mut h, ROW);
    until(&mut h, |h| says(h, "The branch topic stays"));
    press(&mut h, DROP);
    until(&mut h, |h| {
        h.state().prompt.is_none() && h.query_by_label(ROW).is_none()
    });
    assert_eq!(h.state().error, None);
    assert_eq!(missing(&h)?, 0);
    git(&project.path, &["rev-parse", "--verify", "topic"])?;
    assert!(topic.path.with_file_name("aside/new").is_file());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_workspace_on_a_disk_that_is_away_is_not_offered_to_be_dropped() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    std::fs::write(topic.path.join("new"), "x")?;
    git(&topic.path, &["add", "new"])?;
    std::fs::rename(&topic.path, topic.path.with_file_name("aside"))?;
    let project = h.state().project.clone().unwrap();
    let link = "/mnt/ruca-no-such-disk/work/topic/.git\n";
    std::fs::write(project.path.join(".git/worktrees/topic/gitdir"), link)?;
    h.state_mut().next = Some(Navigation::Refresh);
    until(&mut h, |h| h.query_by_label(ROW).is_some());
    press(&mut h, ROW);
    until(&mut h, |h| says(h, "The disk of topic seems to be away"));
    assert!(says(&h, "there is none at /mnt/ruca-no-such-disk"));
    assert!(says(&h, "Connect the disk to get the workspace back"));
    assert!(says(
        &h,
        "git worktree remove \"/mnt/ruca-no-such-disk/work/topic\""
    ));
    assert!(says(&h, "The staged changes in 1 file: new"));
    assert!(!says(&h, "What Ruca keeps for it"));
    assert!(h.query_by_label(DROP).is_none());
    press(&mut h, "Close");
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(h.query_by_label(ROW).is_some());
    Ok(())
}

#[test]
fn whatever_is_at_the_path_the_disk_can_be_away() {
    let path = Path::new("/work/topic");
    let gone = Place::Gone("/work".into());
    for place in [
        Place::Disk("/mnt/a".into()),
        Place::Empty,
        Place::Taken,
        gone,
    ] {
        let text = whereabouts(path, &place);
        assert!(text.contains("disk"), "{text}");
    }
}

#[test]
fn commits_on_no_branch_are_named_with_the_command_that_keeps_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    git(&topic.path, &["checkout", "-q", "--detach"])?;
    git(
        &topic.path,
        &["commit", "-q", "--allow-empty", "-m", "loose"],
    )?;
    record_run(&root.path().join("state"), &topic.path)?;
    ask(&mut h, &topic.path)?;
    assert!(says(&h, "is still running in it"));
    assert!(says(&h, "1 commit is on no branch"));
    assert!(says(&h, "git branch rescued "));
    assert!(!says(&h, "The branch topic stays"));
    press(&mut h, DROP);
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(says(&h, "To keep them, run in the repository: git branch"));
    Ok(())
}
