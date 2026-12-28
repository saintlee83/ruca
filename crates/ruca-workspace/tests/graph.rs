use ruca_workspace::comparison::{
    file::{Source, Target},
    history::{self, Scope},
};
use std::{fs, io, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Jay Lee",
            "-c",
            "user.email=author@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn fixture() -> io::Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("initial"), "first\n")?;
    git(path, &["add", "."]);
    git(
        path,
        &[
            "commit",
            "-qm",
            "Root commit",
            "-m",
            "first paragraph\nsecond line",
        ],
    );
    git(path, &["tag", "start"]);
    git(path, &["switch", "-qc", "side"]);
    fs::write(path.join("side"), "side work\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "Side commit"]);
    git(path, &["switch", "-q", "main"]);
    git(path, &["mv", "initial", "new name"]);
    git(path, &["commit", "-qm", "Rename"]);
    git(
        path,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge subject",
            "-m",
            "Body with a tab\tand 한글\n\nFinal paragraph",
            "side",
        ],
    );
    Ok(tmp)
}

#[test]
fn graph_details_and_patches_keep_merge_parent_order_and_do_not_touch_the_checkout()
-> io::Result<()> {
    let tmp = fixture()?;
    let path = tmp.path();
    fs::write(path.join("side"), "indexed\n")?;
    git(path, &["add", "side"]);
    fs::write(path.join("side"), "working\n")?;
    let snapshot = || {
        (
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["status", "--porcelain"]),
            fs::read(path.join(".git/index")).unwrap(),
            fs::read(path.join(".git/config")).unwrap(),
            fs::read(path.join("side")).unwrap(),
        )
    };
    let before = snapshot();
    let graph = history::list(path, &Scope::All, 200)?;
    let head = &graph.rows[0];
    assert_eq!(head.id, before.0);
    assert_eq!(
        (head.subject.as_str(), head.author.as_str()),
        ("Merge subject", "Jay Lee")
    );
    assert!(head.lanes.contains('*'));
    assert!(head.refs.contains("main"));
    let item = history::details(path, &head.id)?;
    assert_eq!(
        item.parents,
        [
            git(path, &["rev-parse", "HEAD^1"]),
            git(path, &["rev-parse", "HEAD^2"])
        ]
    );
    assert_eq!(item.author, "Jay Lee");
    assert_eq!(item.email, "author@example.invalid");
    assert_eq!(
        item.date,
        git(path, &["show", "-s", "--format=%aI", "HEAD"])
    );
    assert_eq!(
        item.message,
        "Merge subject\n\nBody with a tab\tand 한글\n\nFinal paragraph"
    );
    assert_eq!(item.files.len(), 1);
    assert_eq!(
        (item.files[0].status, item.files[0].path.as_str()),
        ('A', "side")
    );
    let all = history::patch(path, &head.id)?;
    let file = Target {
        path: "side".into(),
        old_path: None,
        source: Source::Commit(head.id.clone()),
    }
    .read(path)?;
    assert!(all.text.contains("+side work"));
    assert_eq!(all.text, file.text);
    assert!(!file.text.contains("working") && !file.text.contains("indexed"));
    assert_eq!(snapshot(), before);
    Ok(())
}

#[test]
fn root_rename_and_ref_scopes_resolve_only_exact_objects() -> io::Result<()> {
    let tmp = fixture()?;
    let path = tmp.path();
    let root = git(path, &["rev-parse", "start"]);
    let item = history::details(path, &root)?;
    assert!(item.parents.is_empty());
    assert_eq!(item.files[0].path, "initial");
    assert!(item.refs.contains("start"));
    let file = Target {
        path: "initial".into(),
        old_path: None,
        source: Source::Commit(root.clone()),
    }
    .read(path)?;
    assert!(file.text.contains("+first"));
    assert_eq!(file.text, history::patch(path, &root)?.text);

    let rename = git(path, &["rev-parse", "HEAD^1"]);
    let item = history::details(path, &rename)?;
    assert_eq!(item.files.len(), 1);
    assert_eq!(item.files[0].status, 'R');
    assert_eq!(item.files[0].old_path.as_deref(), Some("initial"));
    let file = Target {
        path: "new name".into(),
        old_path: Some("initial".into()),
        source: Source::Commit(rename),
    }
    .read(path)?;
    assert!(file.text.contains("rename from initial") && file.text.contains("rename to new name"));

    git(path, &["branch", "start", "HEAD"]);
    let tag = Scope::Chosen(["refs/tags/start".into()].into());
    let branch = Scope::Chosen(["refs/heads/start".into()].into());
    assert_eq!(history::list(path, &tag, 200)?.rows[0].id, root);
    let first = history::list(path, &branch, 1)?;
    assert_eq!(first.rows[0].id, git(path, &["rev-parse", "HEAD"]));
    assert!(first.more);
    git(path, &["branch", "-D", "start"]);
    // What is gone drops out of the filter, and the rest of it stays.
    let gone = history::list(path, &branch, 200)?;
    assert_eq!(gone.scope, Scope::All);
    assert!(gone.rows.len() > 2);
    let both = ["refs/heads/start", "refs/tags/start"].map(str::to_owned);
    let left = history::list(path, &Scope::Chosen(both.into()), 200)?;
    assert_eq!((left.scope, left.rows.len()), (tag, 1));
    assert!(!history::list(path, &Scope::Current, 200)?.rows.is_empty());
    Ok(())
}

#[test]
fn malformed_missing_and_non_commit_ids_are_rejected_without_revision_interpretation()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    assert!(history::list(path, &Scope::All, 200)?.rows.is_empty());
    fs::write(path.join("file"), "initial\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "only"]);
    let blob = git(path, &["rev-parse", "HEAD:file"]);
    for bad in ["HEAD", "HEAD~", "--output=bad", &"a".repeat(40), &blob] {
        assert!(history::details(path, bad).is_err(), "{bad}");
        assert!(history::patch(path, bad).is_err());
    }
    let bad = Scope::Chosen(["--output=bad".into()].into());
    assert_eq!(history::list(path, &bad, 200)?.scope, Scope::All);
    assert!(history::list(path, &Scope::Chosen(Default::default()), 200).is_err());
    assert!(!path.join("bad").exists());
    Ok(())
}

#[test]
fn annotated_tags_use_the_tagged_commit_and_replacement_refs_cannot_change_its_patch()
-> io::Result<()> {
    let tmp = fixture()?;
    let path = tmp.path();
    let original = git(path, &["rev-parse", "start"]);
    git(path, &["tag", "-a", "-m", "release", "release", &original]);
    let other = git(
        path,
        &["commit-tree", "HEAD^{tree}", "-m", "Replacement subject"],
    );
    git(path, &["replace", &original, &other]);
    let chosen = Scope::Chosen(["refs/tags/release".into()].into());
    let page = history::list(path, &chosen, 200)?;
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].subject, "Root commit");
    assert_eq!(page.rows[0].id, original);
    assert!(
        page.refs
            .iter()
            .any(|r| r.name == "refs/tags/release" && r.id == original)
    );
    assert_eq!(history::details(path, &original)?.subject, "Root commit");
    let patch = history::patch(path, &original)?;
    assert!(patch.text.contains("+first") && !patch.text.contains("side work"));
    assert_eq!(
        git(path, &["rev-parse", &format!("refs/replace/{original}")]),
        other
    );
    Ok(())
}

#[test]
fn a_merge_s_commit_diff_shows_what_it_brought_in() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    git(path, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git(path, &["switch", "-qc", "topic"]);
    fs::write(path.join("brought"), "in\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "topic"]);
    git(path, &["switch", "-q", "main"]);
    git(path, &["merge", "-q", "--no-ff", "-m", "merged", "topic"]);
    let diff = || {
        let commit = git(path, &["rev-parse", "HEAD"]);
        let view = ruca_workspace::index::GitInspect::CommitDiff {
            commit: &commit,
            path: None,
        };
        ruca_workspace::index::inspect_git(path, view).map(|diff| diff.text)
    };
    let brought = |diff: &str, files: usize| {
        assert!(diff.contains("+in\n"), "{diff}");
        assert_eq!(diff.matches("\n+++ b/").count(), files, "{diff}");
    };
    brought(&diff()?, 1);
    // One with three parents is also compared with the first alone, whatever the user's Git
    // shows for a merge.
    for branch in ["left", "right"] {
        git(path, &["switch", "-qc", branch, "main"]);
        fs::write(path.join(branch), "in\n")?;
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", branch]);
    }
    git(path, &["switch", "-q", "main"]);
    git(
        path,
        &["merge", "-q", "--no-ff", "-m", "both", "left", "right"],
    );
    git(path, &["config", "log.diffMerges", "combined"]);
    git(path, &["config", "diff.noprefix", "true"]);
    brought(&diff()?, 2);
    // One that keeps only its own side has nothing to show but itself.
    git(path, &["switch", "-qc", "dropped"]);
    git(path, &["rm", "-q", "left"]);
    git(path, &["commit", "-qm", "dropped"]);
    git(path, &["switch", "-q", "main"]);
    git(
        path,
        &[
            "merge", "-q", "--no-ff", "-s", "ours", "-m", "kept", "dropped",
        ],
    );
    let kept = diff()?;
    assert!(kept.contains("    kept\n") && !kept.contains("diff --git"));
    // A first commit has all it holds to show.
    git(path, &["config", "log.showRoot", "false"]);
    git(path, &["switch", "-q", "--orphan", "fresh"]);
    fs::write(path.join("first"), "in\n")?;
    git(path, &["add", "first"]);
    git(path, &["commit", "-qm", "first"]);
    brought(&diff()?, 1);
    Ok(())
}

#[test]
fn recent_commits_keep_the_author_apart_and_an_unborn_branch_has_none() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    assert!(history::recent(tmp.path(), 30)?.is_empty());
    let tmp = fixture()?;
    let rows = history::recent(tmp.path(), 2)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, git(tmp.path(), &["rev-parse", "HEAD"]));
    assert_eq!(rows[0].author, "Jay Lee");
    assert_eq!(
        rows[0].subject,
        git(tmp.path(), &["log", "-1", "--format=%s"])
    );
    Ok(())
}

#[test]
fn a_list_goes_on_where_a_shorter_one_ends_with_the_same_lanes() -> io::Result<()> {
    let tmp = fixture()?;
    let path = tmp.path();
    // Branches that lie over one another for a while, some of them merged.
    for number in 0..6 {
        let branch = format!("branch-{number}");
        git(
            path,
            &["switch", "-qc", &branch, &format!("HEAD~{}", number % 2)],
        );
        git(path, &["commit", "-q", "--allow-empty", "-m", &branch]);
        git(path, &["switch", "-q", "main"]);
        git(path, &["commit", "-q", "--allow-empty", "-m", "main"]);
        if number % 3 > 0 {
            git(path, &["merge", "-q", "--no-ff", "-m", "merge", &branch]);
        }
    }
    let list = |limit| -> io::Result<_> {
        let page = history::list(path, &Scope::All, limit)?;
        let rows = page.rows.into_iter().map(|row| (row.id, row.lanes));
        Ok((rows.collect::<Vec<_>>(), page.more))
    };
    let (all, more) = list(history::MOST)?;
    let commits = all.iter().filter(|(id, _)| !id.is_empty()).count();
    assert!(!more && commits == 20, "{commits}");
    assert!(
        all.iter()
            .any(|(id, lanes)| id.is_empty() && lanes.contains('\\'))
    );
    for limit in 1..commits {
        let (rows, more) = list(limit)?;
        assert!(more);
        assert_eq!(rows, all[..rows.len()], "{limit}");
        assert_eq!(rows.iter().filter(|(id, _)| !id.is_empty()).count(), limit);
    }
    for limit in [0, history::MOST + 1] {
        assert!(history::list(path, &Scope::All, limit).is_err());
    }
    Ok(())
}

#[test]
fn a_repository_with_more_names_than_are_shown_is_only_read_again_after_a_change() -> io::Result<()>
{
    let tmp = fixture()?;
    let path = tmp.path();
    let head = git(path, &["rev-parse", "HEAD"]);
    let start = git(path, &["rev-parse", "start"]);
    git(path, &["pack-refs", "--all"]);
    let mut packed = fs::read_to_string(path.join(".git/packed-refs"))?;
    for number in 0..5000 {
        packed += &format!("{start} refs/tags/then-{number:04}\n");
    }
    fs::write(path.join(".git/packed-refs"), packed)?;
    let page = history::list(path, &Scope::Current, 5)?;
    assert!(page.truncated && page.refs.len() < 5000);
    let look = |seen| history::list_changed(path, &Scope::Current, 5, seen, None);
    assert!(look(page.seen)?.is_none());
    // The last of them is not in the list that is shown.
    git(path, &["tag", "-f", "then-4999", &head]);
    let page = look(page.seen)?.expect("another page");
    assert!(look(page.seen)?.is_none());
    git(path, &["commit", "-q", "--allow-empty", "-m", "Next"]);
    assert!(look(page.seen)?.is_some());
    Ok(())
}
