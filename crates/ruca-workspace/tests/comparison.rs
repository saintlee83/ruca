use ruca_workspace::comparison::{self, Base, Scope, whole};
use std::{fs, io, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(path)
        .args([
            "-c",
            "user.name=Comparison Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repo() -> io::Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("file"), "base\n")?;
    git(path, &["add", "file"]);
    git(path, &["commit", "-qm", "base"]);
    git(path, &["switch", "-qc", "topic"]);
    fs::write(path.join("file"), "base\ncommitted\n")?;
    git(path, &["commit", "-qam", "work"]);
    git(path, &["branch", "release"]);
    Ok(tmp)
}

#[test]
fn explicit_branch_controls_both_endpoints_without_touching_the_checkout() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["branch", "--set-upstream-to=release"]);
    git(path, &["tag", "main", "HEAD"]);
    fs::write(path.join("file"), "base\n")?;
    fs::write(path.join("staged"), "index\n")?;
    git(path, &["add", "staged"]);
    let before = || {
        (
            git(path, &["branch", "--show-current"]),
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["status", "--porcelain=v1"]),
            fs::read(path.join(".git/index")).unwrap(),
            fs::read(path.join("file")).unwrap(),
        )
    };
    let original = before();
    assert_eq!(
        comparison::defaults(path, true)?.reference.unwrap(),
        "refs/heads/release"
    );
    assert_eq!(
        comparison::defaults(path, false)?.reference.unwrap(),
        "refs/heads/main"
    );
    let main = Base::Branch("refs/heads/main".into());
    let (reference, committed) = comparison::read(path, &main, Scope::Committed)?;
    assert_eq!(reference, "refs/heads/main");
    assert!(committed.text.contains("+committed"));
    assert!(!committed.text.contains("+index"));
    let (_, all) = comparison::read(path, &main, Scope::WorkingTree)?;
    assert!(!all.text.contains("committed") && all.text.contains("+index"));
    let (tracking, since_upstream) = comparison::read(path, &Base::Upstream, Scope::Committed)?;
    assert_eq!(tracking, "refs/heads/release");
    assert!(since_upstream.text.is_empty());
    let (_, edits) = comparison::read(path, &Base::Upstream, Scope::WorkingTree)?;
    assert!(edits.text.contains("-committed") && edits.text.contains("+index"));
    assert_eq!(before(), original);
    Ok(())
}

#[test]
fn search_resolves_live_local_and_remote_refs_unambiguously() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["branch", "origin/release", "main"]);
    git(path, &["update-ref", "refs/remotes/origin/release", "HEAD"]);
    git(
        path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/release",
        ],
    );
    git(path, &["branch", "기능/수정"]);
    git(path, &["remote", "add", "origin", "first"]);
    assert!(!comparison::defaults(path, false)?.multiple_remotes);
    git(path, &["remote", "add", "review", "second"]);
    assert!(comparison::defaults(path, false)?.multiple_remotes);
    assert_eq!(
        comparison::search(path, "ORIGIN/Release")?,
        ["refs/heads/origin/release", "refs/remotes/origin/release"]
    );
    assert_eq!(
        comparison::search(path, "refs/remotes/origin")?,
        ["refs/remotes/origin/release"]
    );
    assert_eq!(comparison::search(path, "수정")?, ["refs/heads/기능/수정"]);
    assert!(comparison::search(path, "*").unwrap().is_empty());
    assert_eq!(
        comparison::defaults(path, true)?.reference.unwrap(),
        "refs/remotes/origin/release"
    );
    let (local, remote) = ("refs/heads/origin/release", "refs/remotes/origin/release");
    for (name, changed) in [(local, true), (remote, false)] {
        comparison::validate(path, name)?;
        let (_, patch) = comparison::read(path, &Base::Branch(name.into()), Scope::Committed)?;
        assert_eq!(patch.text.contains("+committed"), changed);
    }
    git(path, &["update-ref", "-d", remote]);
    assert!(comparison::validate(path, remote).is_err());
    assert!(comparison::read(path, &Base::Branch(remote.into()), Scope::Committed).is_err());
    Ok(())
}

#[test]
fn bad_refs_and_disconnected_histories_do_not_silently_fall_back() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    let unrelated = git(path, &["commit-tree", "HEAD^{tree}", "-m", "another root"]);
    git(path, &["update-ref", "refs/heads/separate", &unrelated]);
    for value in [
        "",
        "HEAD",
        "main",
        "refs/heads/main~1",
        "refs/heads/main..HEAD",
        "--stat",
        "refs/tags/main",
        "refs/heads/not-here",
        "refs/heads/separate",
        "refs/heads/main\n--cached",
    ] {
        assert!(comparison::validate(path, value).is_err(), "{value:?}");
        assert!(
            comparison::read(path, &Base::Branch(value.to_owned()), Scope::WorkingTree).is_err(),
            "{value:?}"
        );
    }
    assert_eq!(git(path, &["branch", "--show-current"]), "topic");
    assert!(git(path, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn branches_that_were_merged_into_each_other_are_compared_from_one_base() -> io::Result<()> {
    use comparison::numstat::{Against, Counted, changed};
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["switch", "-q", "main"]);
    fs::write(path.join("theirs"), "theirs\n")?;
    git(path, &["add", "theirs"]);
    git(path, &["commit", "-qm", "theirs"]);
    let theirs = git(path, &["rev-parse", "HEAD"]);
    git(path, &["merge", "-q", "--no-ff", "-m", "ours in", "topic"]);
    git(path, &["switch", "-q", "topic"]);
    git(
        path,
        &["merge", "-q", "--no-ff", "-m", "theirs in", &theirs],
    );
    let bases = git(path, &["merge-base", "--all", "main", "HEAD"]);
    assert_eq!(bases.lines().count(), 2);
    let first = git(path, &["merge-base", "main", "HEAD"]);
    let main = "refs/heads/main".to_owned();
    comparison::validate(path, &main)?;
    let base = Base::Branch(main);
    for scope in [Scope::Committed, Scope::WorkingTree] {
        let (revision, patch) = comparison::snapshot(path, &base, scope)?;
        assert_eq!(revision.merge_base, first);
        assert_eq!(patch.text.trim_end(), git(path, &["diff", &first, "HEAD"]));
    }
    let totals = changed(path, &Against::Base(base), &[], &mut Counted::default())?;
    assert_eq!(totals.unwrap().all().added, 1);
    Ok(())
}

#[test]
fn exact_matches_survive_the_result_limit_and_shell_metacharacters_are_literal() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    for n in 0..22 {
        git(path, &["branch", &format!("earlier/{n}/origin/release")]);
    }
    git(path, &["branch", "origin/release", "main"]);
    git(path, &["update-ref", "refs/remotes/origin/release", "HEAD"]);
    let results = comparison::search(path, "origin/release")?;
    assert_eq!(results.len(), 20);
    assert_eq!(
        &results[..2],
        ["refs/heads/origin/release", "refs/remotes/origin/release"]
    );
    assert!(comparison::search(path, &"한".repeat(700)).is_err());
    assert!(comparison::search(path, "re*")?.is_empty());
    assert!(comparison::search(path, "--output=unsafe")?.is_empty());
    assert!(!path.join("unsafe").exists());
    Ok(())
}

use comparison::file::{Source, Target};

fn target(path: &str, source: Source) -> Target {
    Target {
        path: path.into(),
        old_path: None,
        source,
    }
}

#[test]
fn file_tabs_isolate_the_index_working_copy_and_a_pinned_committed_snapshot() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    fs::write(path.join("file"), "indexed\n")?;
    fs::write(path.join("other"), "unrelated\n")?;
    git(path, &["add", "."]);
    fs::write(path.join("file"), "working\n")?;
    fs::write(path.join("other"), "other edited\n")?;
    let original = fs::read(path.join(".git/index"))?;
    let (rev, listed) = comparison::snapshot(path, &Base::Primary, Scope::CommittedFiles)?;
    assert_eq!(listed.text, "1\t0\tfile\0");
    let staged = target("file", Source::Staged).read(path)?.text;
    assert!(staged.contains("+indexed") && staged.contains("-committed"));
    assert!(!staged.contains("working") && !staged.contains("other"));
    let working = target("file", Source::Unstaged).read(path)?.text;
    assert!(working.contains("-indexed") && working.contains("+working"));
    assert!(!working.contains("other") && !working.contains("committed"));
    assert_eq!(fs::read(path.join(".git/index"))?, original);
    git(path, &["commit", "-qm", "later"]);
    git(path, &["branch", "-f", "main", "HEAD"]);
    let pinned = target("file", Source::Committed(rev)).read(path)?.text;
    assert!(pinned.contains("+committed") && !pinned.contains("indexed"));
    assert!(!pinned.contains("working") && !pinned.contains("other"));
    Ok(())
}

#[test]
fn staged_and_committed_renames_use_both_literal_paths_but_never_show_a_replacement()
-> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["mv", "file", "new name"]);
    fs::write(path.join("new name"), "local edit\n")?;
    let staged = Target {
        old_path: Some("file".into()),
        ..target("new name", Source::Staged)
    };
    let summary = comparison::file::status(path)?;
    assert!(
        summary.text.contains("RM new name\0file\0"),
        "{:?}",
        summary.text
    );
    let rename = staged.read(path)?.text;
    assert!(rename.contains("rename from file") && rename.contains("rename to new name"));
    assert!(!rename.contains("+local edit"));
    assert!(
        target("new name", Source::Unstaged)
            .read(path)?
            .text
            .contains("+local edit")
    );
    git(path, &["commit", "-qm", "rename"]);
    let (rev, listing) = comparison::snapshot(
        path,
        &Base::Branch("refs/heads/release".into()),
        Scope::CommittedFiles,
    )?;
    assert_eq!(listing.text, "0\t0\t\0file\0new name\0");
    let committed = Target {
        source: Source::Committed(rev),
        ..staged.clone()
    };
    assert_eq!(committed.read(path)?.text, rename);
    fs::write(path.join("file"), "unrelated replacement\n")?;
    git(path, &["add", "."]);
    assert!(staged.read(path).is_err());
    assert_eq!(committed.read(path)?.text, rename);
    Ok(())
}

#[test]
fn untracked_files_are_individual_additions_and_do_not_follow_links_or_directory_paths()
-> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    fs::create_dir(path.join("nested"))?;
    let name = "nested/a b.md";
    fs::write(path.join(name), "hello\nworld")?;
    fs::write(path.join("nested/unrelated"), "sibling\n")?;
    let file = target(name, Source::Untracked);
    let patch = file.read(path)?.text;
    assert!(patch.contains("+hello\n+world\n\\ No newline at end of file"));
    assert!(!patch.contains("sibling"));
    assert!(target("nested", Source::Untracked).read(path).is_err());
    assert!(
        comparison::file::status(path)?
            .text
            .contains("?? nested/a b.md\0")
    );
    fs::write(path.join("binary"), b"binary\0bytes")?;
    assert!(
        target("binary", Source::Untracked)
            .read(path)?
            .text
            .contains("Binary files")
    );
    // Git looks for a zero byte in the first 8000 bytes only.
    fs::write(path.join("late"), "x".repeat(8000) + "\0")?;
    let late = target("late", Source::Untracked).read(path)?.text;
    assert!(late.contains("@@ -0,0 +1,1 @@\n+xxx"));
    fs::write(path.join("large"), "한".repeat(150_000))?;
    let large = target("large", Source::Untracked).read(path)?;
    assert!(large.truncated && large.text.len() <= 256 * 1024);
    #[cfg(unix)]
    {
        fs::write(path.join("secret"), "not shown\n")?;
        std::os::unix::fs::symlink("secret", path.join("link"))?;
        let link = target("link", Source::Untracked).read(path)?.text;
        git(path, &["add", "-N", "link"]);
        let git_s_own = target("link", Source::Unstaged).read(path)?.text;
        let shown = |patch: &str| patch[patch.find("--- ").unwrap()..].replace("+1,1 ", "+1 ");
        assert_eq!(shown(&link), shown(&git_s_own));
        assert!(link.contains("+secret\n") && !link.contains("not shown"));
    }
    git(path, &["add", name]);
    assert!(file.read(path).is_err());
    Ok(())
}

#[test]
fn invalid_saved_diff_targets_and_directory_or_glob_pathspecs_never_expand() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    fs::create_dir(path.join("dir"))?;
    fs::write(path.join("dir/one"), "private\n")?;
    git(path, &["add", "."]);
    let folder = target("dir", Source::Staged).read(path)?.text;
    assert!(folder.is_empty(), "{folder}");
    #[cfg(unix)]
    assert!(
        target(":(glob)**", Source::Staged)
            .read(path)?
            .text
            .is_empty()
    );
    for name in [
        "",
        ".",
        "..",
        "../outside",
        "/etc/passwd",
        ".git/config",
        "a//b",
        "dir/../file",
        "line\nfeed",
    ] {
        assert!(
            target(name, Source::Untracked).read(path).is_err(),
            "{name}"
        );
    }
    let (mut rev, _) = comparison::snapshot(path, &Base::Primary, Scope::Committed)?;
    rev.head = "--output=unsafe".into();
    assert!(target("file", Source::Committed(rev)).read(path).is_err());
    assert!(!path.join("unsafe").exists());
    #[cfg(unix)]
    {
        fs::write(path.join(":(glob)**"), "literal\n")?;
        git(path, &["--literal-pathspecs", "add", "--", ":(glob)**"]);
        let patch = target(":(glob)**", Source::Staged).read(path)?.text;
        assert!(patch.contains("+literal") && !patch.contains("private"));
    }
    Ok(())
}

#[test]
fn submodule_patches_ignore_user_log_and_inline_diff_formats() -> io::Result<()> {
    let parent = repo()?;
    let remote = repo()?;
    let path = parent.path();
    git(
        path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            remote.path().to_str().unwrap(),
            "deps/library",
        ],
    );
    git(path, &["commit", "-qm", "track library"]);
    git(path, &["branch", "before-update"]);
    let module = path.join("deps/library");
    let old = git(&module, &["rev-parse", "HEAD"]);
    git(&module, &["switch", "-q", "--detach", "HEAD^"]);
    let new = git(&module, &["rev-parse", "HEAD"]);
    let check = |source: Source| -> io::Result<()> {
        for format in ["log", "diff"] {
            git(path, &["config", "diff.submodule", format]);
            let patch = target("deps/library", source.clone()).read(path)?.text;
            assert!(patch.starts_with("diff --git a/deps/library b/deps/library"));
            assert!(patch.contains(&format!("-Subproject commit {old}")));
            assert!(patch.contains(&format!("+Subproject commit {new}")));
            assert!(!patch.contains("+committed"));
            assert_eq!(git(path, &["config", "diff.submodule"]), format);
        }
        Ok(())
    };
    check(Source::Unstaged)?;
    git(path, &["add", "deps/library"]);
    check(Source::Staged)?;
    git(path, &["commit", "-qm", "update library"]);
    let (revision, _) = comparison::snapshot(
        path,
        &Base::Branch("refs/heads/before-update".into()),
        Scope::CommittedFiles,
    )?;
    check(Source::Committed(revision))?;
    Ok(())
}

#[test]
fn review_patches_use_full_object_ids_and_stable_prefixes_without_changing_git_defaults()
-> io::Result<()> {
    use ruca_workspace::{ChangeView, read_changes};
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["config", "core.abbrev", "5"]);
    git(path, &["config", "diff.noprefix", "true"]);
    fs::write(path.join("file"), "staged\n")?;
    git(path, &["add", "file"]);
    fs::write(path.join("file"), "working\n")?;
    let config = fs::read(path.join(".git/config"))?;
    for area in [ChangeView::Unstaged, ChangeView::Staged, ChangeView::Branch] {
        let list = whole::list(path, area, &Base::Primary, Scope::WorkingTree)?;
        let patch = list.whole.read(path, &list.files[0])?;
        assert!(patch.text.starts_with("diff --git a/file b/file\n"));
        let index = patch
            .text
            .lines()
            .find_map(|line| line.strip_prefix("index "))
            .unwrap();
        let ids = index.split_whitespace().next().unwrap();
        let full = git(path, &["rev-parse", "HEAD"]).len();
        assert!(ids.split("..").all(|id| id.len() == full));
        let original = read_changes(path, area)?;
        assert!(original.text.starts_with("diff --git file file\n"));
    }
    assert_eq!(fs::read(path.join(".git/config"))?, config);
    Ok(())
}

#[test]
fn changes_mode_reads_only_the_literal_head_file_without_touching_git_or_the_worktree()
-> io::Result<()> {
    let folder = repo()?;
    let root = folder.path();
    let path = "docs/한글 [v1].md";
    fs::create_dir(root.join("docs"))?;
    let committed = b"\xef\xbb\xbfhead\r\n";
    fs::write(root.join(path), committed)?;
    fs::write(root.join("docs/한글 v.md"), "similar")?;
    git(root, &["-c", "core.autocrlf=false", "add", "docs"]);
    git(root, &["commit", "-qm", "literal names"]);
    fs::write(root.join(path), "staged\n")?;
    git(root, &["--literal-pathspecs", "add", "--", path]);
    fs::write(root.join(path), "working\n")?;
    let untouched = || {
        (
            git(root, &["rev-parse", "HEAD"]),
            fs::read(root.join(".git/index")).unwrap(),
            fs::read(root.join(path)).unwrap(),
        )
    };
    let before = untouched();
    let original = comparison::editor::read(root, Path::new(path))?;
    assert_eq!(original.commit.as_ref(), Some(&before.0));
    assert_eq!(original.bytes.as_deref(), Some(committed.as_slice()));
    assert!(
        comparison::editor::read(root, Path::new("new.md"))?
            .bytes
            .is_none()
    );
    for bad in ["../file", "/file", ".git/config", "docs/../../file", "docs"] {
        assert!(
            comparison::editor::read(root, Path::new(bad)).is_err(),
            "{bad}"
        );
    }
    assert_eq!(untouched(), before);
    Ok(())
}

#[test]
fn changes_mode_distinguishes_an_unborn_branch_from_a_plain_or_wrong_folder() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let root = folder.path();
    let file = Path::new("new");
    assert!(comparison::editor::read(root, file).is_err());
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join(file), "staged")?;
    git(root, &["add", "new"]);
    let original = comparison::editor::read(root, file)?;
    assert!(original.commit.is_none() && original.bytes.is_none());
    fs::create_dir(root.join("nested"))?;
    assert!(comparison::editor::read(&root.join("nested"), file).is_err());
    git(&root.join("nested"), &["init", "-q", "-b", "main"]);
    assert!(comparison::editor::read(root, Path::new("nested/new")).is_err());
    Ok(())
}

#[test]
fn changes_mode_inside_a_moved_submodule_uses_the_recorded_pointer() -> io::Result<()> {
    let folder = repo()?;
    let remote = repo()?;
    let root = folder.path();
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            remote.path().to_str().unwrap(),
            "deps/library",
        ],
    );
    git(root, &["commit", "-qm", "add module"]);
    let sub = root.join("deps/library");
    let old = git(&sub, &["rev-parse", "HEAD"]);
    git(&sub, &["switch", "-q", "--detach", "HEAD^"]);
    let new = git(&sub, &["rev-parse", "HEAD"]);
    let read = || comparison::editor::read(root, Path::new("deps/library/file"));
    let committed = read()?;
    assert_eq!(committed.commit, Some(old));
    assert_eq!(committed.bytes.unwrap(), b"base\ncommitted\n");
    git(root, &["add", "deps/library"]);
    let staged = read()?;
    assert_eq!(staged.commit, Some(new));
    assert_eq!(staged.bytes.unwrap(), b"base\n");
    Ok(())
}

#[cfg(unix)]
#[test]
fn changes_mode_rejects_redirected_parents_and_non_file_tree_entries() -> io::Result<()> {
    let repo = repo()?;
    let outside = tempfile::tempdir()?;
    let root = repo.path();
    std::os::unix::fs::symlink(outside.path(), root.join("redirect"))?;
    assert!(comparison::editor::read(root, Path::new("redirect/other")).is_err());
    std::os::unix::fs::symlink("file", root.join("was-a-link"))?;
    git(root, &["add", "was-a-link"]);
    git(root, &["commit", "-qm", "symlink"]);
    fs::remove_file(root.join("was-a-link"))?;
    fs::write(root.join("was-a-link"), "now a regular file")?;
    assert!(comparison::editor::read(root, Path::new("was-a-link")).is_err());
    assert_eq!(
        fs::read_to_string(root.join("was-a-link"))?,
        "now a regular file"
    );
    Ok(())
}

#[test]
fn viewer_patches_hold_whole_files_until_those_are_too_large() -> io::Result<()> {
    use ruca_workspace::{
        ChangeView,
        comparison::file::{Source, Target},
    };
    let tmp = repo()?;
    let path = tmp.path();
    let read = |lines: usize| -> io::Result<[String; 2]> {
        let whole = |word: &str| {
            let rows = (1..=lines).map(|n| format!("line {n}\n"));
            rows.collect::<String>().replacen("line 50\n", word, 1)
        };
        fs::write(path.join("file"), whole("before\n"))?;
        git(path, &["commit", "-qam", "whole"]);
        fs::write(path.join("file"), whole("after\n"))?;
        let target = Target {
            path: "file".into(),
            old_path: None,
            source: Source::Unstaged,
        };
        let one = target.read(path)?;
        // The branch view takes its patch from another command.
        let head = Base::Branch("refs/heads/topic".into());
        let list = whole::list(path, ChangeView::Branch, &head, Scope::WorkingTree)?;
        let all = list.whole.read(path, &list.files[0])?;
        assert!(!all.truncated && !one.truncated);
        Ok([all.text, one.text])
    };
    for text in read(200)? {
        assert!(text.contains("@@ -1,200 +1,200 @@"), "{text}");
        assert!(text.contains("\n line 1\n") && text.contains("\n line 200\n"));
    }
    for text in read(300_000)? {
        assert!(text.contains("@@ -47,7 +47,7 @@"));
        assert!(!text.contains("\n line 200\n"));
    }
    // One patch of everything ends where the CLI says it does, unlike a list of the files.
    let main = Base::Primary;
    let (_, everything) = comparison::read(path, &main, Scope::Committed)?;
    assert!(everything.truncated && everything.text.len() <= 256 * 1024);
    Ok(())
}

#[test]
fn pull_request_pictures_come_from_local_objects_and_are_never_fetched() -> io::Result<()> {
    use comparison::picture::{Side, read};
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["reset", "-q", "--hard"]);
    git(path, &["mv", "file", "moved"]);
    git(path, &["commit", "-qm", "rename"]);
    let head = git(path, &["rev-parse", "HEAD"]);
    git(path, &["switch", "-q", "main"]);
    fs::write(path.join("file"), "main moved on\n")?;
    git(path, &["commit", "-qam", "later"]);
    let base = git(path, &["rev-parse", "HEAD"]);
    let side = |base: Option<&String>, path: &str| Side::Pull {
        base: base.cloned(),
        head: head.clone(),
        path: path.into(),
    };
    let shown = |side: &Side| read(path, None, side, "moved");
    assert_eq!(shown(&side(Some(&base), "file"))?, b"base\n");
    assert_eq!(shown(&side(None, "moved"))?, b"base\ncommitted\n");
    for absent in [
        side(Some(&"a".repeat(40)), "file"),
        side(Some(&"--all".into()), "file"),
        side(None, "gone"),
    ] {
        let error = shown(&absent).unwrap_err().to_string();
        assert!(error.contains("not on this computer"), "{error}");
    }

    // The head alone is not enough for the original version: its base has to be fetched too.
    let clone = tempfile::tempdir()?;
    git(clone.path(), &["init", "-q"]);
    git(path, &["branch", "-f", "request", &head]);
    let source = path.to_str().unwrap();
    git(clone.path(), &["fetch", "-q", source, "request"]);
    let original = || read(clone.path(), None, &side(Some(&base), "file"), "moved");
    let error = original().unwrap_err().to_string();
    assert!(error.contains("and its base branch"), "{error}");
    git(clone.path(), &["fetch", "-q", source, "main"]);
    assert_eq!(original()?, b"base\n");

    git(path, &["config", "uploadpack.allowFilter", "true"]);
    let parent = tempfile::tempdir()?;
    let url = format!("file://{}", path.display());
    let filter = ["clone", "-q", "--no-checkout", "--filter=blob:none"];
    git(parent.path(), &[&filter[..], &[&url, "partial"]].concat());
    let partial = parent.path().join("partial");
    let objects = || git(&partial, &["count-objects", "-v"]);
    let before = objects();
    assert!(read(&partial, None, &side(None, "moved"), "moved").is_err());
    assert_eq!(objects(), before);
    Ok(())
}

#[test]
fn picture_sides_come_from_the_named_version_and_never_from_outside_the_workspace() -> io::Result<()>
{
    use comparison::picture::{Side, read};
    let tmp = repo()?;
    let path = tmp.path();
    let head = git(path, &["rev-parse", "HEAD"]);
    let blob = git(path, &["rev-parse", "main:file"]);
    fs::write(path.join("file"), "index\n")?;
    git(path, &["add", "file"]);
    fs::write(path.join("file"), "disk\n")?;
    let side = |side: Side| read(path, None, &side, "file");
    assert_eq!(side(Side::Blob(blob.clone()))?, b"base\n");
    assert_eq!(side(Side::Commit(head.clone()))?, b"base\ncommitted\n");
    assert_eq!(side(Side::Index)?, b"index\n");
    assert_eq!(side(Side::Working)?, b"disk\n");
    assert!(side(Side::Blob("HEAD:file".into())).is_err());
    for name in ["../file", "/file", ".git/config", "gone"] {
        assert!(read(path, None, &Side::Working, name).is_err(), "{name}");
    }
    let file = fs::File::create(path.join("large"))?;
    file.set_len((16 << 20) + 1)?;
    let error = read(path, None, &Side::Working, "large").unwrap_err();
    assert!(error.to_string().contains("16 MiB"));
    file.set_len(16 << 20)?;
    assert_eq!(read(path, None, &Side::Working, "large")?.len(), 16 << 20);

    let outside = repo()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.path().join("file"), path.join("link"))?;
        symlink(outside.path(), path.join("folder"))?;
        for name in ["link", "folder/file"] {
            assert!(read(path, None, &Side::Working, name).is_err(), "{name}");
        }
        assert!(read(path, Some("folder"), &Side::Index, "folder/file").is_err());
    }
    let source = outside.path().to_str().unwrap();
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    git(path, &[&add[..], &[source, "library"]].concat());
    fs::write(path.join("library/file"), "module disk\n")?;
    let module = |side: Side| read(path, Some("library"), &side, "library/file");
    assert_eq!(module(Side::Index)?, b"base\ncommitted\n");
    assert_eq!(module(Side::Working)?, b"module disk\n");
    assert!(read(path, Some("library"), &Side::Index, "file").is_err());
    Ok(())
}

#[test]
fn a_picture_in_git_lfs_is_read_from_this_computer_or_not_at_all() -> io::Result<()> {
    use comparison::picture::{Side, read};
    use sha2::{Digest, Sha256};
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["reset", "-q", "--hard"]);
    let id = format!("{:x}", Sha256::digest(b"pixels"));
    let pointer = |size: usize| {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize {size}\n")
    };
    fs::write(path.join("file"), pointer(6))?;
    git(path, &["commit", "-qam", "lfs"]);
    let head = Side::Commit(git(path, &["rev-parse", "HEAD"]));
    let refused = |side: &Side| read(path, None, side, "file").unwrap_err().to_string();
    assert!(refused(&head).contains("not on this computer"));
    let keep = |folder: &Path, bytes: &str| -> io::Result<()> {
        let folder = folder.join("objects").join(&id[..2]).join(&id[2..4]);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(&id), bytes)
    };
    // Other bytes of the same size are not the file.
    keep(&path.join(".git/lfs"), "PIXELS")?;
    assert!(refused(&head).contains("not on this computer"));
    keep(&path.join(".git/lfs"), "pixels")?;
    // A worktree has them from its repository.
    let other = tempfile::tempdir()?;
    let tree = other.path().join("tree");
    git(
        path,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    for (place, side) in [
        (path, &head),
        (path, &Side::Index),
        (path, &Side::Working),
        (&*tree, &head),
    ] {
        assert_eq!(read(place, None, side, "file")?, b"pixels");
    }
    // The user's own folder for them.
    let own = tempfile::tempdir()?;
    git(
        path,
        &["config", "lfs.storage", own.path().to_str().unwrap()],
    );
    assert!(refused(&head).contains("not on this computer"));
    keep(own.path(), "pixels")?;
    assert_eq!(read(path, None, &head, "file")?, b"pixels");
    // A pointer that says something else than the file is none for it, and a longer text is a file.
    fs::write(path.join("file"), pointer(5))?;
    assert!(refused(&Side::Working).contains("not on this computer"));
    fs::write(path.join("file"), pointer((16 << 20) + 1))?;
    assert!(refused(&Side::Working).contains("16 MiB"));
    let text = pointer(6) + "more\n";
    fs::write(path.join("file"), &text)?;
    assert_eq!(read(path, None, &Side::Working, "file")?, text.as_bytes());
    Ok(())
}

#[test]
fn a_branch_s_commits_end_at_its_base_and_one_is_missed_after_a_rebase() -> io::Result<()> {
    use comparison::branch::{commits, has};
    let tmp = repo()?;
    let path = tmp.path();
    let subjects = |base: &Base, limit| -> io::Result<(Vec<String>, bool, bool)> {
        let found = commits(path, base, limit)?;
        let subjects = found.rows.into_iter().map(|row| row.subject).collect();
        Ok((subjects, found.more, found.on_top))
    };
    git(path, &["commit", "-qm", "more", "--allow-empty"]);
    let picked = git(path, &["rev-parse", "HEAD"]);
    let own = ["more".to_owned(), "work".to_owned()];
    assert_eq!(subjects(&Base::Primary, 10)?, (own.to_vec(), false, true));
    assert_eq!(
        subjects(&Base::Primary, 1)?,
        (own[..1].to_vec(), true, true)
    );
    // Its own branch on a remote is no base, and neither is one that is missing.
    git(path, &["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    git(path, &["remote", "add", "origin", "nowhere"]);
    for base in [
        "refs/heads/topic",
        "refs/remotes/origin/topic",
        "refs/heads/gone",
    ] {
        let (all, _, on_top) = subjects(&Base::Branch(base.into()), 10)?;
        assert_eq!((all.len(), on_top), (3, false), "{base}");
    }
    assert!(has(path, &picked)?);
    git(
        path,
        &["commit", "-q", "--amend", "-m", "reworded", "--allow-empty"],
    );
    assert!(!has(path, &picked)?);
    assert!(has(path, "HEAD").is_err());
    git(path, &["switch", "-q", "--orphan", "fresh"]);
    assert!(!has(path, &picked)?);
    assert!(subjects(&Base::Primary, 10)?.0.is_empty());
    Ok(())
}

#[test]
fn one_commit_s_files_are_counted_for_a_root_a_merge_a_rename_and_a_binary_file() -> io::Result<()>
{
    use comparison::numstat::{commit, files};
    let tmp = repo()?;
    let path = tmp.path();
    let root = commit(path, &git(path, &["rev-parse", "main"]))?;
    let listed = files(&root.list.text);
    assert_eq!((root.parents, listed.len()), (0, 1));
    assert_eq!((listed[0].path, listed[0].lines), ("file", Some((1, 0))));

    git(path, &["mv", "file", "renamed name"]);
    fs::write(path.join("picture.bin"), [0, 1, 2])?;
    fs::create_dir(path.join("tests"))?;
    fs::write(path.join("tests/한글.rs"), "one\ntwo")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "side"]);
    let one = commit(path, &git(path, &["rev-parse", "HEAD"]))?;
    let listed: Vec<_> = files(&one.list.text)
        .iter()
        .map(|file| (file.old, file.path, file.lines))
        .collect();
    assert_eq!(
        listed,
        [
            (None, "picture.bin", None),
            (Some("file"), "renamed name", Some((0, 0))),
            (None, "tests/한글.rs", Some((2, 0))),
        ]
    );
    let totals = one.totals.unwrap();
    assert_eq!(
        (totals.files, totals.tests.added, totals.source.added),
        (3, 2, 0)
    );

    git(path, &["switch", "-q", "main"]);
    fs::write(path.join("other"), "other\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "other"]);
    git(path, &["merge", "-q", "--no-edit", "topic"]);
    // What the merge brought to main, not what main had.
    let merge = commit(path, &git(path, &["rev-parse", "HEAD"]))?;
    assert_eq!(merge.parents, 2);
    let names: Vec<_> = files(&merge.list.text).iter().map(|f| f.path).collect();
    assert_eq!(
        names,
        ["file", "picture.bin", "renamed name", "tests/한글.rs"]
    );
    assert!(commit(path, &"0".repeat(40)).is_err());
    Ok(())
}

#[test]
fn working_totals_count_each_line_once_with_untracked_files() -> io::Result<()> {
    use comparison::numstat::{Against, Counted, changed};
    let tmp = repo()?;
    let path = tmp.path();
    let main = Against::Base(Base::Primary);
    let mut counted = Counted::default();
    let mut lines = |against: &Against, untracked: &[&str]| -> io::Result<Option<(u64, u64)>> {
        let untracked: Vec<_> = untracked.iter().map(|name| name.to_string()).collect();
        let totals = changed(path, against, &untracked, &mut counted)?;
        Ok(totals.map(|totals| (totals.all().added, totals.all().removed)))
    };
    // The same line is staged and then edited: one line, not two.
    fs::write(path.join("file"), "base\ncommitted\nstaged\n")?;
    git(path, &["add", "file"]);
    fs::write(path.join("file"), "base\ncommitted\nedited\n")?;
    fs::write(path.join("new"), "a\nb")?;
    fs::write(path.join("empty"), "")?;
    fs::write(path.join("blob"), [0, 10, 10])?;
    let untracked = ["new", "empty", "blob", "gone"];
    assert_eq!(lines(&Against::Head, &untracked)?, Some((3, 0)));
    assert_eq!(lines(&main, &untracked)?, Some((4, 0)));
    fs::write(path.join("new"), "a\nb\nc\nd\n")?;
    assert_eq!(lines(&main, &untracked)?, Some((6, 0)));
    // Removed from the index only, the file would count as deleted and as new.
    git(path, &["rm", "-q", "--cached", "-f", "file"]);
    assert_eq!(lines(&main, &["file"])?, None);
    git(path, &["reset", "-q", "--hard"]);
    // Nothing to compare with before the first commit.
    git(path, &["switch", "-q", "--orphan", "fresh"]);
    assert_eq!(lines(&Against::Head, &[])?, None);
    Ok(())
}
