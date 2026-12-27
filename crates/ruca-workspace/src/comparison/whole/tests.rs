use super::*;
use crate::{canonical_path, git};
use std::path::PathBuf;

fn try_git(path: &Path, args: &[&str]) -> std::process::Output {
    let who = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
    let mut git = git::git(path);
    git.args(who)
        .args(["-c", "commit.gpgSign=false"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args);
    git.output().unwrap()
}

fn git(path: &Path, args: &[&str]) -> String {
    let said = git::checked(try_git(path, args)).unwrap();
    String::from_utf8(said).unwrap().trim_end().to_owned()
}

fn lines(word: &str) -> String {
    (1..=30).map(|n| format!("{word} {n}\n")).collect()
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = canonical_path(dir.path()).unwrap().join("repo");
    fs::create_dir(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["config", "core.autocrlf", "false"]);
    (dir, path)
}

fn commit_all(path: &Path) {
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "commit"]);
}

fn view(path: &Path, view: ChangeView, scope: Scope) -> List {
    list(path, view, &Base::Primary, scope).unwrap()
}

type Listed<'a> = (&'a str, Kind, Option<(u32, u32)>);

fn names(list: &List) -> Vec<Listed<'_>> {
    let files = list.files.iter();
    files.map(|f| (&*f.path, f.kind, f.lines)).collect()
}

fn patch(path: &Path, list: &List, name: &str) -> io::Result<String> {
    let file = list.files.iter().find(|file| file.path == name).unwrap();
    list.whole.read(path, file).map(|patch| patch.text)
}

#[test]
fn a_cut_off_list_keeps_its_complete_records() {
    let head = "100644 100644 aa bb";
    let whole = format!(
        ":{head} M\0a b\0:{head} R090\0old\0new\0:000000 100644 00 00 U\0both\0:{head} M\0both\0\
         :160000 160000 aa bb M\0:sub\x003\t1\ta b\x001\t0\t\0old\0new\x000\t0\tboth\x004\t0\tboth\0-\t-\t:sub\0"
    );
    let files = parse(&whole);
    let found: Vec<_> = files
        .iter()
        .map(|f| (&*f.path, f.old_path.as_deref(), f.kind, f.lines))
        .collect();
    assert_eq!(
        found,
        [
            ("a b", None, Kind::Tracked, Some((3, 1))),
            ("new", Some("old"), Kind::Tracked, Some((1, 0))),
            ("both", None, Kind::Conflict, Some((4, 0))),
            (":sub", None, Kind::Submodule, None),
        ]
    );
    for end in 0..whole.len() {
        let cut = parse(&whole[..end]);
        assert!(cut.len() <= files.len());
        for (cut, file) in cut.iter().zip(&files) {
            assert_eq!((&cut.path, &cut.old_path), (&file.path, &file.old_path));
        }
    }
}

#[test]
fn every_kind_of_change_is_listed_and_its_own_patch_is_read() -> io::Result<()> {
    let (dir, path) = repo();
    let lib = dir.path().join("lib");
    fs::create_dir(&lib)?;
    git(&lib, &["init", "-q", "-b", "main"]);
    fs::write(lib.join("inside"), "one\n")?;
    commit_all(&lib);
    for name in ["edited", "gone", "moved", "kept"] {
        fs::write(path.join(name), lines(name))?;
    }
    fs::write(path.join("picture"), b"a\0b")?;
    git(&path, &["add", "-A"]);
    git(&path, &["submodule", "--quiet", "add", "../lib", "sub"]);
    commit_all(&path);
    git(&path, &["switch", "-qc", "topic"]);
    fs::write(path.join("committed"), "work\n")?;
    commit_all(&path);

    git(&path, &["mv", "moved", "there"]);
    fs::write(path.join("edited"), lines("edited") + "more\n")?;
    fs::write(path.join("picture"), b"a\0c")?;
    fs::remove_file(path.join("gone"))?;
    fs::write(path.join("sub/inside"), "two\n")?;
    fs::create_dir(path.join("folder"))?;
    fs::write(path.join("folder/new [1]"), "new\nfile\n")?;
    fs::create_dir(path.join("nested"))?;
    git(&path.join("nested"), &["init", "-q"]);
    fs::write(path.join("nested/own"), "own\n")?;

    use Kind::*;
    let unstaged = view(&path, ChangeView::Unstaged, Scope::WorkingTree);
    assert!(!unstaged.truncated);
    assert_eq!(
        names(&unstaged),
        [
            ("edited", Tracked, Some((1, 0))),
            ("folder/new [1]", Untracked, None),
            ("gone", Tracked, Some((0, 30))),
            ("nested", Repository, None),
            ("picture", Tracked, None),
            ("sub", Submodule, Some((0, 0))),
        ]
    );
    assert_eq!(unstaged.files[1].size, Some(9));
    for (name, expected) in [
        ("edited", "\n+more\n"),
        ("folder/new [1]", "@@ -0,0 +1,2 @@\n+new\n+file\n"),
        ("gone", "deleted file mode"),
        ("picture", "Binary files a/picture and b/picture differ"),
        ("sub", "-dirty\n"),
    ] {
        let patch = patch(&path, &unstaged, name)?;
        assert!(patch.contains(expected), "{name}: {patch}");
        assert!(patch.starts_with(&format!("diff --git a/{name} b/{name}\n")));
    }

    let staged = view(&path, ChangeView::Staged, Scope::WorkingTree);
    assert_eq!(names(&staged), [("there", Tracked, Some((0, 0)))]);
    assert_eq!(staged.files[0].old_path.as_deref(), Some("moved"));
    assert!(patch(&path, &staged, "there")?.contains("rename from moved"));

    // Everything since the base: what was committed, and the files as they are now.
    let since = view(&path, ChangeView::Branch, Scope::WorkingTree);
    let paths: Vec<_> = since.files.iter().map(|f| &*f.path).collect();
    let expected = "committed edited folder/new [1] gone nested picture sub there";
    assert_eq!(paths.join(" "), expected);
    assert!(patch(&path, &since, "committed")?.contains("+work"));
    assert!(patch(&path, &since, "edited")?.contains("\n+more\n"));
    assert!(patch(&path, &since, "there")?.contains("rename from moved"));
    assert!(patch(&path, &since, "folder/new [1]")?.contains("+file"));

    let committed = view(&path, ChangeView::Branch, Scope::Committed);
    assert_eq!(names(&committed), [("committed", Tracked, Some((1, 0)))]);
    assert!(patch(&path, &committed, "committed")?.contains("+work"));
    let head = git(&path, &["rev-parse", "HEAD"]);
    let one = commit(&path, &head)?;
    assert_eq!(names(&one), names(&committed));
    assert_eq!(
        one.whole.source(&one.files[0]),
        Source::Commit(head.clone())
    );
    assert!(patch(&path, &one, "committed")?.contains("+work"));
    let first = git(&path, &["rev-parse", "main"]);
    let paths = commit(&path, &first)?.files.len();
    assert_eq!(paths, 7, "with .gitmodules, against the empty tree");
    assert!(commit(&path, "HEAD").is_err());
    Ok(())
}

#[test]
fn a_conflict_shows_both_sides_and_a_deleted_one_says_so() -> io::Result<()> {
    let (_dir, path) = repo();
    fs::write(path.join("both"), lines("base"))?;
    fs::write(path.join("dropped"), lines("base"))?;
    commit_all(&path);
    git(&path, &["switch", "-qc", "other"]);
    fs::write(
        path.join("both"),
        lines("base").replace("base 5\n", "theirs\n"),
    )?;
    fs::write(path.join("dropped"), lines("base") + "theirs\n")?;
    commit_all(&path);
    git(&path, &["switch", "-q", "main"]);
    fs::write(
        path.join("both"),
        lines("base").replace("base 5\n", "ours\n"),
    )?;
    fs::remove_file(path.join("dropped"))?;
    commit_all(&path);
    assert!(!try_git(&path, &["merge", "-q", "other"]).status.success());

    let unstaged = view(&path, ChangeView::Unstaged, Scope::WorkingTree);
    let kinds: Vec<_> = unstaged.files.iter().map(|f| (&*f.path, f.kind)).collect();
    assert_eq!(
        kinds,
        [("both", Kind::Conflict), ("dropped", Kind::Conflict)]
    );
    let both = patch(&path, &unstaged, "both")?;
    assert!(both.starts_with("diff --cc both\n"), "{both}");
    assert!(both.contains("\n +ours\n") && both.contains("\n+ theirs\n"));
    let dropped = patch(&path, &unstaged, "dropped")?;
    assert!(dropped.starts_with("diff --cc dropped\n"), "{dropped}");
    assert!(dropped.contains("* Unmerged path dropped"), "{dropped}");
    let staged = view(&path, ChangeView::Staged, Scope::WorkingTree);
    assert!(staged.files.iter().all(|file| file.kind == Kind::Conflict));

    // Once it is settled, the list from before names a conflict that is gone.
    git(&path, &["add", "both"]);
    let error = patch(&path, &unstaged, "both").unwrap_err().to_string();
    assert!(error.contains("Refresh Source Control"), "{error}");
    Ok(())
}

#[test]
fn a_changed_file_differs_from_its_listing_and_an_unchanged_one_does_not() -> io::Result<()> {
    let (_dir, path) = repo();
    fs::write(path.join("a"), "one\n")?;
    fs::write(path.join("b"), "one\n")?;
    commit_all(&path);
    for name in ["a", "b", "new"] {
        fs::write(path.join(name), "two\n")?;
    }
    let read = || view(&path, ChangeView::Unstaged, Scope::WorkingTree).files;
    let before = read();
    assert_eq!(read(), before);
    // The same lengths and counts.
    let later = SystemTime::now() + std::time::Duration::from_secs(5);
    for name in ["a", "new"] {
        fs::write(path.join(name), "six\n")?;
        fs::File::options()
            .write(true)
            .open(path.join(name))?
            .set_modified(later)?;
    }
    let after = read();
    let same: Vec<_> = before.iter().zip(&after).map(|(a, b)| a == b).collect();
    assert_eq!(same, [false, true, false]);
    // A name that no command line takes back is refused before Git is asked.
    let odd = File {
        path: "a\nb".into(),
        ..before[0].clone()
    };
    let error = Whole::Unstaged.read(&path, &odd).err().unwrap().to_string();
    assert!(error.contains("name has characters"), "{error}");
    Ok(())
}

#[test]
fn two_names_that_only_look_the_same_are_two_files() {
    let head = "100644 100644 aa bb M";
    let files = parse(&format!(":{head}\0a\u{fffd}\0:{head}\0a\u{fffd}\0"));
    assert_eq!(files.len(), 2);
}

/// The files' own patches, one after the other, are what Git shows of everything.
fn same_as_git(path: &Path, list: &List, args: &[&str]) -> io::Result<()> {
    let mut whole = git::git(path);
    whole
        .env("GIT_DIFF_OPTS", "--unified=1000000")
        .args(["-c", "core.quotePath=false", "diff"])
        .args(["--no-ext-diff", "--no-textconv", "--no-color"])
        .args(["--full-index", "--find-renames", "--submodule=short"])
        .args(args);
    let whole = String::from_utf8(git::checked(whole.output()?)?).unwrap();
    let mut own = String::new();
    for file in &list.files {
        if matches!(file.kind, Kind::Untracked | Kind::Repository) {
            continue;
        }
        let patch = list.whole.read(path, file)?;
        assert!(!patch.truncated);
        if let Some((added, removed)) = file.lines {
            let body = patch.text.split_once("\n@@").map_or("", |(_, body)| body);
            let count = |sign| body.lines().filter(|l| l.starts_with(sign)).count() as u32;
            // Git counts no lines of a dirty submodule, though its patch has them.
            if file.kind == Kind::Tracked && !patch.text.contains("\ndiff --git") {
                assert_eq!((count('+'), count('-')), (added, removed), "{}", file.path);
            }
        }
        own += &patch.text;
    }
    assert!(!whole.is_empty());
    assert_eq!(own, whole, "{args:?}");
    Ok(())
}

#[test]
fn the_patches_of_all_files_together_are_git_s_own_diff() -> io::Result<()> {
    let (dir, path) = repo();
    let lib = dir.path().join("lib");
    fs::create_dir(&lib)?;
    git(&lib, &["init", "-q", "-b", "main"]);
    for text in ["one\n", "two\n"] {
        fs::write(lib.join("inside"), text)?;
        commit_all(&lib);
    }
    let write = |name: &str, bytes: &[u8]| {
        let file = path.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    };
    for name in [
        "edited",
        "gone",
        "moved",
        "swap",
        "pack/in",
        "pack/more",
        "a [1]",
        "a 1",
        "한글",
    ] {
        write(name, lines(name).as_bytes());
    }
    write("picture", b"a\0b");
    write("emptied", b"text\n");
    write("ends", b"one\ntwo");
    write("windows", b"one\r\ntwo\r\n");
    write("locked", b"one\n");
    write(".gitattributes", b"locked -diff\n");
    git(&path, &["submodule", "--quiet", "add", "../lib", "sub"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        write("typed", b"text\n");
        write("script", b"run\n");
        write("\"quoted\"\t*?\\/x", b"text\n");
        write(":(glob)**", b"text\n");
        symlink("edited", path.join("link"))?;
        symlink("edited", path.join("unlinked"))?;
    }
    commit_all(&path);
    let first = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["switch", "-qc", "topic"]);

    write("edited", (lines("edited") + "more\n").as_bytes());
    fs::remove_file(path.join("gone"))?;
    fs::remove_file(path.join("moved"))?;
    write("there/moved", (lines("moved") + "more\n").as_bytes());
    // A file becomes a folder, and a folder a file.
    fs::remove_file(path.join("swap"))?;
    write("swap/in", b"in\n");
    write("swap/more", b"more\n");
    fs::remove_dir_all(path.join("pack"))?;
    write("pack", b"packed\n");
    write("a [1]", b"text\n");
    write("a 1", b"text\n");
    write("한글", b"text\n");
    write("picture", b"a\0c");
    write("emptied", b"");
    write("empty", b"");
    write("ends", b"one\ntwo\n");
    write("windows", b"one\ntwo\r\n");
    write("locked", b"two\n");
    git(&path.join("sub"), &["checkout", "-q", "HEAD^"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        fs::remove_file(path.join("typed"))?;
        symlink("edited", path.join("typed"))?;
        fs::set_permissions(path.join("script"), fs::Permissions::from_mode(0o755))?;
        fs::remove_file(path.join("unlinked"))?;
        write("unlinked", b"text\n");
        fs::remove_file(path.join("link"))?;
        symlink("elsewhere", path.join("link"))?;
        fs::remove_dir_all(path.join("\"quoted\"\t*?\\"))?;
        write("\"quoted\"\t*?\\", b"a file\n");
        write(":(glob)**", b"more\n");
    }
    let unstaged = view(&path, ChangeView::Unstaged, Scope::WorkingTree);
    same_as_git(&path, &unstaged, &[])?;
    // Listed without their content.
    git(&path, &["add", "-N", "there/moved", "swap/in"]);
    let unstaged = view(&path, ChangeView::Unstaged, Scope::WorkingTree);
    same_as_git(&path, &unstaged, &[])?;

    git(&path, &["add", "-A"]);
    let staged = view(&path, ChangeView::Staged, Scope::WorkingTree);
    same_as_git(&path, &staged, &["--cached"])?;
    let since = view(&path, ChangeView::Branch, Scope::WorkingTree);
    same_as_git(&path, &since, &[&first])?;
    commit_all(&path);
    let committed = view(&path, ChangeView::Branch, Scope::Committed);
    let topic = git(&path, &["rev-parse", "HEAD"]);
    same_as_git(&path, &committed, &[&first, &topic])?;
    same_as_git(&path, &commit(&path, &topic)?, &[&first, &topic])?;

    // A merge is compared with its first parent.
    git(&path, &["switch", "-q", "main"]);
    write("own", b"own\n");
    commit_all(&path);
    git(&path, &["merge", "-q", "--no-ff", "-m", "merge", "topic"]);
    let merge = git(&path, &["rev-parse", "HEAD"]);
    same_as_git(&path, &commit(&path, &merge)?, &["HEAD^1", "HEAD"])?;
    Ok(())
}

/// macOS keeps such a name as it was given, but Git composes the one it is asked for.
#[cfg(target_os = "macos")]
#[test]
fn a_name_that_was_committed_decomposed_has_its_patch() -> io::Result<()> {
    let (_dir, path) = repo();
    let name = "e\u{301}";
    fs::write(path.join(name), "one\n")?;
    git(&path, &["-c", "core.precomposeunicode=false", "add", "-A"]);
    git(&path, &["commit", "-qm", "commit"]);
    git(&path, &["config", "core.precomposeunicode", "true"]);
    fs::write(path.join(name), "two\n")?;
    let unstaged = view(&path, ChangeView::Unstaged, Scope::WorkingTree);
    assert!(patch(&path, &unstaged, name)?.contains("+two"));
    let head = git(&path, &["rev-parse", "HEAD"]);
    let one = commit(&path, &head)?;
    assert!(patch(&path, &one, name)?.contains("+one"));
    Ok(())
}
