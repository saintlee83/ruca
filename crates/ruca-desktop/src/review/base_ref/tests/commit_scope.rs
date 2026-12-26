use super::*;
use crate::{review::file::Source, tabs::Tab};

fn pick_commit(h: &mut Window, subject: &str) {
    h.get_by_label("One commit…").click();
    let row = format!("{subject}, ");
    wait(h, subject, |h| h.query_by_label_contains(&row).is_some());
    h.get_by_label_contains(&row).click();
    h.run_steps(3);
}

#[test]
fn one_commit_s_files_open_and_offer_nothing_to_stage_until_the_branch_loses_it() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    let id = git(&path, &["rev-parse", "HEAD"]);
    h.get_by_label("Discard all");
    h.get_by_label("One commit…").click();
    wait(&mut h, "the branch's commits", |h| {
        h.query_by_label_contains("feature, ").is_some()
    });
    h.get_by_label("Commits on this branch");
    assert!(h.query_by_label_contains("base, ").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    pick_commit(&mut h, "feature");
    label(&mut h, "Committed file");
    h.get_by_label("Leave this commit");
    label(&mut h, "1 line added, 1 line deleted");
    for gone in ["untracked.txt", "Stage all", "Discard all", "Discard file"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
    h.get_by_label("Committed file").click();
    h.run_steps(4);
    finish_reads(&mut h);
    let Some(Tab::Diff(tab)) = h.state().front_tab() else {
        panic!("the commit's change of the file")
    };
    assert_eq!(tab.target.source, Source::Commit(id.clone()));
    h.get_by_label("View the whole commit").click();
    h.run_steps(4);
    assert!(h.state().review.history.is_some());

    // The filter reaches the commit's files too.
    h.state_mut().review.filter = "absent".into();
    h.run_steps(3);
    h.get_by_label("No changed files match \"absent\"");
    h.state_mut().review.filter.clear();

    // Another workspace starts with its own changes.
    h.state_mut().select_workspace(other);
    label(&mut h, "Branch second");
    assert!(!h.state().review.commit_scope.shown());
    h.state_mut().select_workspace(path.clone());
    label(&mut h, "Branch topic");
    finish_reads(&mut h);

    pick_commit(&mut h, "feature");
    label(&mut h, "Committed file");
    git(&path, &["commit", "-q", "--amend", "-m", "reworded"]);
    h.state_mut().review.invalidate();
    wait(&mut h, "the end of the scope", |h| {
        !h.state().review.commit_scope.shown()
    });
    h.run_steps(3);
    let said = crate::toast::said(&h.ctx).join("\n");
    assert!(said.contains("is no longer on this branch"), "{said}");
    h.get_by_label("untracked.txt");
    finish_reads(&mut h);
    Ok(())
}
