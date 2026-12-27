use super::*;
use crate::{
    Store,
    comparison::{editor, file},
    git,
    index::{GitInspect, inspect_git, local_files::discard, stage_paths},
};

fn git(path: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
    let mut git = git::git(path);
    git.args(who)
        .args(["-c", "commit.gpgSign=false"])
        .args(["-c", "protocol.file.allow=always"])
        .args(["-c", "core.quotePath=false"])
        .args(args);
    let said = git::checked(git.output().unwrap()).unwrap();
    String::from_utf8(said).unwrap().trim_end().to_owned()
}

fn repo() -> (tempfile::TempDir, Store, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = canonical_path(dir.path()).unwrap().join("repo");
    fs::create_dir(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["config", "core.autocrlf", "false"]);
    let store = Store::new(dir.path().join("profile"));
    (dir, store, path)
}

fn status(path: &Path) -> Vec<String> {
    let text = file::status(path).unwrap().text;
    let rows = text.split_terminator('\0').skip(1);
    rows.map(str::to_owned).collect()
}

fn committed(path: &Path, name: &str) -> Option<String> {
    let bytes = editor::read(path, Path::new(name)).unwrap().bytes;
    bytes.map(|bytes| String::from_utf8(bytes).unwrap())
}

fn said(path: &Path, view: GitInspect<'_>) -> String {
    inspect_git(path, view).unwrap().text
}

/// The letters of `name` in parts, as macOS programs write them.
fn apart(name: &str) -> String {
    name.nfd().collect()
}

/// Two names that are one file on the disk here, or two that are two files.
fn pairs(one_file: bool) -> impl Iterator<Item = [String; 2]> {
    let hangul = "한글 문서.md";
    let pairs = [
        (
            !cfg!(target_os = "linux"),
            ["README.md", "readme.md"].map(String::from),
        ),
        (
            cfg!(target_os = "macos"),
            [hangul.to_owned(), apart(hangul)],
        ),
    ];
    let pairs = pairs.into_iter().filter(move |(one, _)| *one == one_file);
    pairs.map(|(_, pair)| pair)
}

/// Where the disk keeps two such names apart, they stay two files.
#[test]
fn names_that_are_two_files_on_the_disk_stay_two() -> io::Result<()> {
    for pair in pairs(false) {
        let [one, other] = pair.each_ref().map(String::as_str);
        let (_dir, store, path) = repo();
        for name in [one, other] {
            fs::write(path.join(name), name)?;
        }
        git(&path, &["add", "--", one]);
        git(&path, &["commit", "-qm", "one"]);
        assert!(!one_file(&path, Path::new(one), Path::new(other)));
        assert_eq!(on_disk(&path, Path::new(other)), Path::new(other));
        assert_eq!(committed(&path, one).as_deref(), Some(one));
        assert_eq!(committed(&path, other), None);
        assert_eq!(status(&path), [format!("?? {other}")]);
        stage_paths(&path, &[other.into()], true)?;
        assert_eq!(status(&path), [format!("A  {other}")]);
        stage_paths(&path, &[one.into()], false)?;
        assert_eq!(status(&path), [format!("A  {other}")]);
        stage_paths(&path, &[other.into()], false)?;
        fs::write(path.join(one), "edited")?;
        discard(&store, &path, &[other.into()])?;
        assert!(!path.join(other).exists());
        assert_eq!(fs::read_to_string(path.join(one))?, "edited");
        assert_eq!(status(&path), [format!(" M {one}")]);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn the_disk_says_how_a_name_is_spelled() -> io::Result<()> {
    let (_dir, _, path) = repo();
    let disk = PathBuf::from(apart("문서/한글 문서.md"));
    fs::create_dir(path.join(disk.parent().unwrap()))?;
    fs::write(path.join(&disk), "")?;
    fs::write(path.join("readme.md"), "")?;
    std::os::unix::fs::symlink("readme.md", path.join(apart("링크")))?;
    let on_disk = |name: &str| super::on_disk(&path, Path::new(name));
    assert_eq!(on_disk("문서/한글 문서.md"), disk);
    assert_eq!(on_disk("README.MD"), Path::new("readme.md"));
    // A link is not followed. What is gone keeps its name, in the folder as it is.
    assert_eq!(on_disk("링크"), Path::new(&apart("링크")));
    let gone = disk.with_file_name("새 글.md");
    assert_eq!(on_disk("문서/새 글.md"), gone);
    assert_eq!(on_disk("../readme.md"), Path::new("../readme.md"));

    let one_file = |one: &str, other: &str| super::one_file(&path, one.as_ref(), other.as_ref());
    assert!(one_file("README.md", "readme.md"));
    assert!(one_file("문서/한글 문서.md", disk.to_str().unwrap()));
    assert!(one_file("문서/없음", &apart("문서/없음")));
    assert!(!one_file("문서/없음", "문서/한글 문서.md"));
    assert!(!one_file("gone.md", "GONE.md"));

    let folder = path.join(disk.parent().unwrap());
    let typed = path.join("문서/한글 문서.md");
    assert_eq!(within(&folder, &typed).unwrap(), Path::new("한글 문서.md"));
    assert_eq!(within(&folder, &path.join("readme.md")), None);
    Ok(())
}

/// Git composes the names it reads from the disk, and keeps the letter case of the commit.
#[test]
fn git_is_asked_by_the_name_it_has() -> io::Result<()> {
    for pair in pairs(true) {
        let [told, disk] = pair.each_ref().map(String::as_str);
        let (_dir, store, path) = repo();
        fs::write(path.join(told), "old\n")?;
        git(&path, &["add", "."]);
        git(&path, &["commit", "-qm", "first"]);
        fs::rename(path.join(told), path.join(disk))?;
        fs::write(path.join(disk), "new\n")?;
        let changed = [format!(" M {told}")];
        assert_eq!(status(&path), changed);
        for name in [disk, told] {
            let file = Path::new(name);
            assert_eq!(committed(&path, name).as_deref(), Some("old\n"), "{name:?}");
            let (line, limit, skip) = (1, 9, 0);
            let blame = said(&path, GitInspect::BlameLine { path: file, line });
            assert!(blame.contains("\n\tnew"), "{blame}");
            #[cfg(feature = "git-inspection")]
            {
                let blame = crate::index::committed::blame_at(&path, file, None)?;
                assert_eq!(blame["headText"], "old\n", "{blame}");
            }
            let path_of = Some(file);
            let history = GitInspect::History {
                limit,
                skip,
                path: path_of,
            };
            assert!(said(&path, history).ends_with("first\n"));

            stage_paths(&path, &[name.into()], true)?;
            assert_eq!(status(&path), [format!("M  {told}")]);
            stage_paths(&path, &[name.into()], false)?;
            assert_eq!(status(&path), changed);
            // Git has the file, so it is not a new one that a discard would delete.
            discard(&store, &path, &[name.into()])?;
            assert_eq!(fs::read_to_string(path.join(disk))?, "old\n");
            assert!(status(&path).is_empty());
            fs::write(path.join(disk), "new\n")?;
        }
        // A new file that Git does not have goes by any of its names.
        let new = path.join(format!("New {disk}"));
        fs::write(&new, "")?;
        discard(&store, &path, &[format!("New {told}").into()])?;
        assert!(!new.exists());
    }
    Ok(())
}

/// Such a name comes with a commit from elsewhere, as an upload to a web page. Git then lists the
/// file a second time, as a new one with the composed name.
#[cfg(target_os = "macos")]
#[test]
fn a_file_committed_with_its_name_in_parts_is_no_new_file() -> io::Result<()> {
    use comparison::{Base, Scope, whole};
    let (_dir, store, path) = repo();
    let (kept, told) = (apart("한글 문서.md"), "한글 문서.md");
    fs::write(path.join(&kept), "old\n")?;
    git(&path, &["-c", AS_NAMED, "add", "."]);
    git(&path, &["commit", "-qm", "first"]);
    git(&path, &["config", "core.precomposeunicode", "true"]);
    assert_eq!(
        git(&path, &["status", "--porcelain", "-z"]),
        format!("?? {told}\0")
    );
    assert!(status(&path).is_empty());
    for name in [&*kept, told] {
        fs::write(path.join(&kept), "new\n")?;
        let changed = [format!(" M {kept}")];
        assert_eq!(status(&path), changed);
        let unstaged = crate::ChangeView::Unstaged;
        let whole = whole::list(&path, unstaged, &Base::Primary, Scope::WorkingTree)?;
        let files: Vec<_> = whole.files.iter().map(|file| &file.path).collect();
        assert_eq!(files, [&kept]);
        assert_eq!(committed(&path, name).as_deref(), Some("old\n"));
        stage_paths(&path, &[name.into()], true)?;
        assert_eq!(status(&path), [format!("M  {kept}")]);
        stage_paths(&path, &[name.into()], false)?;
        assert_eq!(status(&path), changed);
        discard(&store, &path, &[name.into()])?;
        assert_eq!(fs::read_to_string(path.join(&kept))?, "old\n");
    }
    fs::write(path.join(&kept), "new\n")?;
    fs::write(path.join("새 글.md"), "")?;
    crate::index::scoped::stage(&path, true, &Default::default(), None)?;
    assert_eq!(status(&path), [format!("M  {kept}"), "A  새 글.md".into()]);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_conflict_and_a_submodule_are_found_by_the_name_on_the_disk() -> io::Result<()> {
    use crate::index::conflict::{Resolution, resolve};
    let (_dir, store, path) = repo();
    let (disk, told) = (apart("한글 문서.md"), "한글 문서.md");
    let commit = |text: &str| {
        fs::write(path.join(told), text).unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "-qm", "commit"]);
    };
    commit("base\n");
    git(&path, &["switch", "-qc", "topic"]);
    commit("topic\n");
    git(&path, &["switch", "-q", "main"]);
    commit("main\n");
    let mut merge = git::git(&path);
    assert!(!merge.args(["merge", "topic"]).output()?.status.success());
    fs::remove_file(path.join(told))?;
    fs::write(path.join(&disk), "both\n")?;
    resolve(&store, &path, Path::new(&disk), Resolution::MarkResolved)?;
    assert_eq!(status(&path), [format!("M  {told}")]);
    git(&path, &["commit", "-qm", "merge"]);

    let (_other, _, sub) = repo();
    fs::write(sub.join("a.md"), "old\n")?;
    git(&sub, &["add", "."]);
    git(&sub, &["commit", "-qm", "commit"]);
    git(
        &path,
        &["submodule", "--quiet", "add", sub.to_str().unwrap(), "모듈"],
    );
    git(&path, &["commit", "-qm", "module"]);
    fs::rename(path.join("모듈"), path.join(apart("모듈")))?;
    let read = editor::read(&path, Path::new(&apart("모듈/a.md")))?;
    assert!(read.submodule);
    assert_eq!(read.bytes.as_deref(), Some(&b"old\n"[..]));
    Ok(())
}
