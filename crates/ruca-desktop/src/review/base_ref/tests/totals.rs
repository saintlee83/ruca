use super::*;

#[test]
fn the_totals_follow_the_scope_and_tell_tests_apart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    fs::create_dir(path.join("tests"))?;
    fs::write(path.join("tests/new.rs"), "one\ntwo\n")?;
    fs::write(path.join("added"), "in a commit\n")?;
    git(&path, &["add", "added"]);
    git(&path, &["commit", "-qm", "more"]);
    h.state_mut().review.invalidate();
    let uncommitted = "4 lines added, 1 line deleted — test code: 2 lines added, 0 lines deleted";
    label(&mut h, uncommitted);
    h.get_by_label(uncommitted).hover();
    wait(&mut h, "the breakdown", |h| {
        h.query_by_label("Code breakdown").is_some()
    });
    h.get_by_label("Source");
    h.get_by_label("Tests");
    assert!(h.query_by_label("Generated").is_none());
    h.get_by_label("All changes").click();
    label(
        &mut h,
        "5 lines added, 1 line deleted — test code: 2 lines added, 0 lines deleted",
    );
    finish_reads(&mut h);
    Ok(())
}
