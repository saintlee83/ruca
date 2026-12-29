use super::*;
use crate::review::tree::tests::{Panel, click, git, hover, panel, run, settled};
use egui_kittest::kittest::Queryable;

/// Source Control of a repository whose merge stopped at a conflict in `both`.
fn merging(root: &Path) -> io::Result<(Panel, PathBuf)> {
    let (mut h, repo) = panel(root, &["both", "other"])?;
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "one"]);
    git(&repo, &["branch", "side"]);
    for branch in ["side", "main"] {
        git(&repo, &["switch", "-q", branch]);
        std::fs::write(repo.join("both"), format!("{branch}\n"))?;
        git(&repo, &["commit", "-qam", branch]);
    }
    assert!(!run(&repo, &["merge", "-q", "side"]).status.success());
    h.state_mut().0.invalidate();
    settled(&mut h, |h| h.query_by_label("Conflicts, 1 files").is_some());
    Ok((h, repo))
}

#[test]
fn the_plus_of_a_conflict_asks_while_markers_are_left() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = merging(root.path())?;
    let status = || git(&repo, &["status", "--porcelain"]);
    let asked = |h: &Panel| h.query_by_label("Mark as resolved?").is_some();
    let plus = |h: &mut Panel, asks: bool| {
        hover(h, "both");
        click(h, "Mark both resolved");
        settled(h, |h| asked(h) == asks);
    };
    plus(&mut h, true);
    h.get_by_label("1: <<<<<<< HEAD");
    h.get_by_label("5: >>>>>>> side");
    click(&mut h, "Cancel");
    assert!(!asked(&h));
    assert_eq!(status(), "UU both\n");
    // What changed since the question is asked about again.
    plus(&mut h, true);
    let text = "one\n<<<<<<< HEAD\nmain\n";
    std::fs::write(repo.join("both"), text)?;
    click(&mut h, "Mark as resolved");
    settled(&mut h, |h| h.query_by_label("2: <<<<<<< HEAD").is_some());
    assert_eq!(status(), "UU both\n");
    click(&mut h, "Mark as resolved");
    settled(&mut h, |h| {
        h.query_by_label("Staged changes, 1 files").is_some()
    });
    assert_eq!(git(&repo, &["show", ":both"]), text);
    Ok(())
}

#[test]
fn a_file_without_markers_is_settled_at_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = merging(root.path())?;
    std::fs::write(repo.join("both"), "main and side\n")?;
    hover(&mut h, "both");
    click(&mut h, "Mark both resolved");
    settled(&mut h, |h| {
        h.query_by_label("Staged changes, 1 files").is_some()
    });
    assert_eq!(git(&repo, &["show", ":both"]), "main and side\n");
    Ok(())
}

#[test]
fn a_folder_in_the_place_of_a_conflict_is_offered_nothing_that_is_refused() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = merging(root.path())?;
    std::fs::remove_file(repo.join("both"))?;
    std::fs::create_dir(repo.join("both"))?;
    crate::watch::ask_again(&h.ctx);
    hover(&mut h, "both");
    h.run_steps(3);
    assert!(h.query_by_label_contains("Mark both").is_none());
    assert!(h.query_by_label_contains("Keep both").is_none());
    std::fs::rename(repo.join("both"), repo.join("folder"))?;
    crate::watch::ask_again(&h.ctx);
    h.run_steps(3);
    h.get_by_label("Keep both deleted");
    Ok(())
}

#[test]
fn a_file_that_came_into_conflict_since_it_was_listed_is_left_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = panel(root.path(), &["both", "other"])?;
    git(&repo, &["add", "both"]);
    git(&repo, &["commit", "-qm", "one"]);
    std::fs::write(repo.join("both"), "edited\n")?;
    h.state_mut().0.invalidate();
    settled(&mut h, |h| h.query_by_label("Changes, 2 files").is_some());
    // Without a marker, as in a picture. The list still has it as a change.
    let blob = git(&repo, &["rev-parse", "HEAD:both"]);
    let sides = [1, 2, 3].map(|n| format!("100644 {} {n}\tboth\n", blob.trim()));
    let lines = format!("0 {}\tboth\n{}", "0".repeat(40), sides.concat());
    std::fs::write(root.path().join("index"), lines)?;
    let input = std::fs::File::open(root.path().join("index"))?;
    let mut index = std::process::Command::new("git");
    index.current_dir(&repo).stdin(input);
    assert!(
        index
            .args(["update-index", "--index-info"])
            .status()?
            .success()
    );
    for label in ["Stage both", "Stage all"] {
        hover(&mut h, "both");
        click(&mut h, label);
        settled(&mut h, |h| h.query_by_label("Conflicts, 1 files").is_some());
        assert!(git(&repo, &["status", "--porcelain"]).starts_with("UU both\n"));
        if label == "Stage both" {
            h.get_by_label_contains("both is in conflict now");
            // Only what was listed as a change has the buttons.
            h.state_mut().0.status.generation += 1;
            h.state_mut().0.status.result = Some(Ok(Changes {
                text: "## main\0 M both\0?? other\0".into(),
                truncated: false,
            }));
            h.run_steps(2);
        }
    }
    let staged = [PathBuf::from("other"), "both".into()];
    assert!(still_whole(&repo, &staged).is_err());
    assert!(still_whole(&repo, &staged[..1]).is_ok());
    Ok(())
}
