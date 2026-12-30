use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

struct Fixture {
    root: tempfile::TempDir,
}

/// All that is below a folder: links as links, and files with their mode and content.
fn all(folder: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn walk(at: &Path, top: &Path, found: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let content = if meta.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if meta.is_dir() {
                walk(&path, top, found);
                vec![]
            } else {
                fs::read(&path).unwrap()
            };
            let mode = meta.permissions().mode();
            found.insert(path.strip_prefix(top).unwrap().into(), (mode, content));
        }
    }
    let mut found = BTreeMap::new();
    walk(folder, folder, &mut found);
    found
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn git_in(folder: &Path, args: &[&str]) -> Vec<u8> {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let out = git::git(folder).args(who).args(args).output().unwrap();
    git::checked(out).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let fixture = Self { root };
        fs::create_dir(fixture.at("")).unwrap();
        fixture.git(&["init", "-q"]);
        fixture
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.path().join("work").join(path)
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        git_in(&self.at(""), args)
    }

    fn open(&self) -> io::Result<Snapshots> {
        Snapshots::open(&self.root.path().join("profile"), &self.at(""), soon())
    }

    fn take(&self) -> Uuid {
        let name = Uuid::new_v4();
        self.open().unwrap().take(name).unwrap();
        name
    }

    fn plan(&self, name: Uuid) -> Plan {
        self.open().unwrap().plan(name).unwrap()
    }

    fn restore(&self, name: Uuid) -> Option<PathBuf> {
        let snapshots = self.open().unwrap();
        let plan = snapshots.plan(name).unwrap();
        snapshots.restore(name, &plan, None).unwrap().finish()
    }

    /// The files without the user's repository.
    fn files(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let mut files = all(&self.at(""));
        files.retain(|path, _| !path.starts_with(".git"));
        files
    }
}

#[test]
fn all_kinds_of_changes_go_back_and_the_repository_stays_as_it_was() {
    let f = Fixture::new();
    f.write(".gitignore", "secret\nbuilt/\n");
    // The project's attributes would change the bytes, and one filter fails.
    f.write(".gitattributes", "*.txt text eol=lf\n*.big filter=broken\n");
    f.git(&["config", "filter.broken.clean", "false"]);
    f.git(&["config", "filter.broken.required", "true"]);
    f.write("kept.txt", "a\r\nb\n");
    f.write("data.big", "big");
    f.write("staged", "one");
    f.write("run", "#!/bin/sh\n");
    fs::set_permissions(f.at("run"), fs::Permissions::from_mode(0o750)).unwrap();
    f.write("deep/er/file", "deep");
    f.write("name with\nnewline and \u{e9} \"quote\"", "odd");
    f.write("*", "star");
    f.write("becomes/a", "folder");
    f.write("was", "file");
    f.write("secret", "mine");
    f.write("built/out", "out");
    symlink("staged", f.at("link")).unwrap();
    f.git(&["add", "staged", "run", ".gitignore"]);
    f.git(&["commit", "-qm", "One"]);
    f.write("staged", "two");
    f.git(&["add", "staged"]);
    f.write("staged", "three");
    let before = f.files();
    let repository = all(&f.at(".git"));

    let name = f.take();
    assert_eq!(all(&f.at(".git")), repository);

    f.write("kept.txt", "changed");
    f.write("data.big", "changed");
    f.write("staged", "four");
    fs::set_permissions(f.at("run"), fs::Permissions::from_mode(0o640)).unwrap();
    fs::remove_dir_all(f.at("deep")).unwrap();
    fs::remove_file(f.at("name with\nnewline and \u{e9} \"quote\"")).unwrap();
    fs::remove_file(f.at("*")).unwrap();
    fs::remove_dir_all(f.at("becomes")).unwrap();
    f.write("becomes", "a file");
    fs::remove_file(f.at("was")).unwrap();
    f.write("was/now/deeper", "a folder");
    fs::remove_file(f.at("link")).unwrap();
    symlink("/etc/hosts", f.at("link")).unwrap();
    f.write("fresh/new", "new");

    let plan = f.plan(name);
    // becomes, was/now/deeper and fresh/new.
    assert_eq!((plan.put_back(), plan.deleted(), plan.left), (10, 3, 0));
    let kept = f.restore(name).unwrap();
    assert_eq!(f.files(), before);
    assert_eq!(all(&f.at(".git")), repository);
    assert_eq!(fs::read(kept.join("staged")).unwrap(), b"four");
    assert_eq!(fs::read(kept.join("fresh/new")).unwrap(), b"new");
    assert_eq!(
        fs::read_link(kept.join("link")).unwrap(),
        Path::new("/etc/hosts")
    );
    assert_eq!(fs::read("/etc/hosts").unwrap().len(), {
        fs::metadata("/etc/hosts").unwrap().len() as usize
    });
    let plan = f.plan(name);
    assert_eq!((plan.put_back(), plan.deleted()), (0, 0));
}

#[test]
fn what_was_not_kept_is_never_deleted_or_written() {
    let f = Fixture::new();
    f.write(".gitignore", ".env\nout/\n");
    f.write(".env", "password");
    f.write("out/a", "built");
    f.write("half/x.log", "log");
    f.write(".git/info/exclude", "*.log\n");
    f.write("large", vec![1; FILE_LIMIT as usize + 1]);
    f.write("grows", "small");
    f.write("nested/file", "theirs");
    git_in(&f.at("nested"), &["init", "-q"]);
    f.write("later/file", "ours");
    f.write("behind/file", "ours");
    f.write("noted", "ours");
    let outside = f.root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "outside").unwrap();
    let name = f.take();

    // All of those are untracked files for Git now.
    f.write(".gitignore", "noted\n");
    f.write(".git/info/exclude", "");
    f.write("large", "small by now");
    fs::remove_dir_all(f.at("nested/.git")).unwrap();
    f.write("half/new", "new");
    f.write("grows", vec![2; FILE_LIMIT as usize + 1]);
    f.write("noted", "changed and ignored");
    git_in(&f.at("later"), &["init", "-q"]);
    f.write("later/file", "theirs by now");
    fs::remove_dir_all(f.at("behind")).unwrap();
    symlink(&outside, f.at("behind")).unwrap();

    let plan = f.plan(name);
    // The link is new, so it goes, and then its folder comes back.
    assert_eq!((plan.put_back(), plan.deleted(), plan.left), (3, 2, 2));
    f.restore(name);
    let read = |path: &str| fs::read(f.at(path)).unwrap();
    assert_eq!(read(".gitignore"), b".env\nout/\n");
    assert_eq!(read(".env"), b"password");
    assert_eq!(read("out/a"), b"built");
    assert_eq!(read("half/x.log"), b"log");
    assert!(!f.at("half/new").exists());
    assert_eq!(read("large"), b"small by now");
    assert_eq!(read("nested/file"), b"theirs");
    assert_eq!(read("later/file"), b"theirs by now");
    assert_eq!(read("grows").len() as u64, FILE_LIMIT + 1);
    assert_eq!(read("noted"), b"ours");
    assert!(!f.at("behind").is_symlink());
    assert_eq!(read("behind/file"), b"ours");
    assert_eq!(fs::read(outside.join("file")).unwrap(), b"outside");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);

    // An ignored link stays, and nothing goes through it.
    let name = f.take();
    fs::remove_dir_all(f.at("behind")).unwrap();
    symlink(&outside, f.at("behind")).unwrap();
    f.write(".gitignore", "behind\n");
    let plan = f.plan(name);
    assert_eq!((plan.put_back(), plan.deleted(), plan.left), (1, 0, 1));
    f.restore(name);
    assert!(f.at("behind").is_symlink());
    assert_eq!(fs::read(outside.join("file")).unwrap(), b"outside");
}

#[test]
fn a_file_under_another_spelling_of_its_name_is_not_lost() {
    let f = Fixture::new();
    f.write("Read.me", "one");
    f.write("Same", "same");
    let name = f.take();
    fs::rename(f.at("Same"), f.at("same")).unwrap();
    fs::rename(f.at("Read.me"), f.at("read.me")).unwrap();
    f.write("read.me", "two");
    f.restore(name);
    let files: Vec<_> = f.files().into_values().map(|(_, text)| text).collect();
    assert_eq!(files, [&b"one"[..], b"same"]);
}

#[test]
fn a_workspace_that_changed_since_it_was_shown_is_left_alone() {
    let f = Fixture::new();
    f.write("a", "one");
    let name = f.take();
    f.write("a", "two");
    let shown = f.plan(name);
    for (path, text) in [("a", "three"), ("b", "new")] {
        f.write("a", "two");
        f.write(path, text);
        let before = f.files();
        let refused = f.open().unwrap().restore(name, &shown, None).map(|_| ());
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("changed since"), "{refused}");
        assert_eq!(f.files(), before);
        assert!(f.plan(name).unfinished.is_none());
    }
}

#[test]
fn an_undo_changes_only_what_the_rewind_changed() {
    let f = Fixture::new();
    f.write(".gitignore", "*.o\n");
    for path in ["edited", "again", "gone", "hidden", "other", "both"] {
        f.write(path, "one");
    }
    let name = f.take();
    for path in ["edited", "again", "hidden", "both"] {
        f.write(path, "two");
    }
    fs::set_permissions(f.at("edited"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(f.at("gone")).unwrap();
    f.write("made/deep/file", "new");
    // Git ignores this one by now, and it goes back all the same.
    f.write(".gitignore", "*.o\nhidden\n");
    let before = f.files();

    let undo = Uuid::new_v4();
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    let does = |plan: &Plan| -> Vec<_> {
        let files = plan.files.iter();
        files.map(|f| (f.path.clone(), f.does, f.foreign)).collect()
    };
    let of = |path: &str, does, foreign| (path.to_owned(), does, foreign);
    use Does::*;
    let rewind = [
        of(".gitignore", PutBack, false),
        of("again", PutBack, false),
        of("both", PutBack, false),
        of("edited", PutBack, false),
        of("gone", BroughtBack, false),
        of("hidden", PutBack, false),
        of("made/deep/file", Deleted, false),
    ];
    assert_eq!(does(&plan), rewind);
    let written = fs::metadata(f.at("again")).unwrap().modified().unwrap();
    let written = written.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    let touched = |at: usize| plan.files[at].touched.map(|at| at[0]);
    assert_eq!(touched(1), Some(written.as_millis() as u64));
    assert_eq!(touched(4), None);
    let restored = snapshots.restore(name, &plan, Some(undo)).unwrap();
    restored.finish().unwrap();
    drop(snapshots);
    assert!(!f.at("made").exists());

    // The user goes on in the files.
    f.write("again", "by hand");
    f.write("both", "two");
    f.write("other", "by hand");
    f.write("fresh", "by hand");
    fs::remove_file(f.at("edited")).unwrap();
    let shown = f.plan(undo);
    let back = [
        of(".gitignore", PutBack, false),
        of("again", PutBack, true),
        of("edited", BroughtBack, true),
        of("gone", Deleted, false),
        of("hidden", PutBack, false),
        of("made/deep/file", BroughtBack, false),
    ];
    assert_eq!(does(&shown), back);
    assert_eq!((shown.put_back(), shown.deleted()), (5, 1));

    // Ruca ended in the middle of it: the next try does the rest.
    f.write("made/deep/file", "new");
    f.write("gone", "one and more");
    let snapshots = f.open().unwrap();
    let refused = snapshots.restore(undo, &shown, None).err().unwrap();
    assert!(Changed::is(&refused), "{refused}");
    let rest = snapshots.plan(undo).unwrap();
    let foreign: Vec<_> = rest.files.iter().filter(|file| file.foreign).collect();
    assert_eq!((rest.files.len(), foreign.len()), (5, 3));
    // This file is not in the list, so it is no reason to ask again.
    f.write("fresh", "by hand again");
    let copies = snapshots.restore(undo, &rest, None).unwrap().finish();
    let copies = copies.unwrap();
    let copy = |path: &str| fs::read_to_string(copies.join(path)).unwrap();
    assert_eq!(
        (copy("again"), copy("gone")),
        ("by hand".into(), "one and more".into())
    );
    let mut after = f.files();
    for (path, text) in [("other", "by hand"), ("fresh", "by hand again")] {
        assert_eq!(after.remove(Path::new(path)).unwrap().1, text.as_bytes());
    }
    let mut before = before;
    before.remove(Path::new("other"));
    assert_eq!(after, before);
}

#[test]
fn an_undo_that_cannot_be_kept_stops_the_rewind() {
    let f = Fixture::new();
    f.write("a", "one");
    let name = f.take();
    f.write("a", "two");
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    // A file is where the folder of its name has to be.
    let undo = Uuid::new_v4();
    let refs = snapshots.place.join("git/refs/ruca");
    fs::create_dir_all(refs.join(undo.to_string()).join("in the way")).unwrap();
    fs::write(refs.join(undo.to_string()).join("in the way/file"), "").unwrap();
    assert!(snapshots.restore(name, &plan, Some(undo)).is_err());
    assert_eq!(fs::read(f.at("a")).unwrap(), b"two");
    assert!(snapshots.plan(name).unwrap().unfinished.is_none());
}

#[test]
fn a_failure_half_way_puts_the_files_back() {
    let f = Fixture::new();
    f.write(".gitignore", "*.o\n");
    f.write("a", "one");
    f.write("gone", "one");
    f.write("z", "one");
    let name = f.take();
    f.write("a", "two");
    f.write("new/file", "new");
    fs::remove_file(f.at("gone")).unwrap();
    // The file can't come back while Git ignores what is in this folder.
    fs::remove_file(f.at("z")).unwrap();
    f.write("z/kept.o", "built");
    let before = f.files();
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    let refused = snapshots
        .restore(name, &plan, None)
        .err()
        .unwrap()
        .to_string();
    assert!(refused.contains("z: a folder"), "{refused}");
    assert!(refused.contains("Nothing was changed"), "{refused}");
    assert_eq!(f.files(), before);

    fs::remove_dir_all(f.at("z")).unwrap();
    let before = f.files();
    let plan = snapshots.plan(name).unwrap();
    let restored = snapshots.restore(name, &plan, None).unwrap();
    assert_eq!(fs::read(f.at("a")).unwrap(), b"one");
    // Ruca ends here, and the next time says where the files are.
    drop(restored);
    drop(snapshots);
    let copies = f.plan(name).unfinished.unwrap();
    assert_eq!(fs::read(copies.join("a")).unwrap(), b"two");

    f.write("a", "two");
    fs::remove_file(f.at("gone")).unwrap();
    fs::remove_file(f.at("z")).unwrap();
    f.write("new/file", "new");
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    let restored = snapshots.restore(name, &plan, None).unwrap();
    restored.undo().unwrap();
    assert_eq!(f.files(), before);
}

#[test]
fn what_somebody_writes_at_that_moment_stays() {
    let f = Fixture::new();
    f.write("edited", "one");
    f.write("gone", "one");
    symlink("one", f.at("link")).unwrap();
    let name = f.take();
    f.write("edited", "two");
    f.write("made", "new");
    fs::remove_file(f.at("gone")).unwrap();
    fs::remove_file(f.at("link")).unwrap();
    symlink("two", f.at("link")).unwrap();
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    // The files as they were then, where a rewind makes them ready.
    let ready = f.root.path().join("ready");
    fs::create_dir(&ready).unwrap();
    for path in ["edited", "gone"] {
        fs::write(ready.join(path), "one").unwrap();
    }
    symlink("one", ready.join("link")).unwrap();
    let before = f.files();

    // After the last look at all files, and before their turn.
    f.write("edited", "by hand");
    f.write("gone", "by hand");
    f.write("made", "by hand");
    fs::remove_file(f.at("link")).unwrap();
    symlink("by hand", f.at("link")).unwrap();
    let theirs = f.files();
    for change in &plan.changes {
        let one = vec![change.clone()];
        let (made, refused) = restore::apply(&snapshots.dir, one, &ready, false);
        assert!(refused[0].contains("at this moment"), "{refused:?}");
        assert!(made.is_empty());
    }
    assert_eq!(f.files(), theirs);

    // Nor is it lost when the files go back as they were, as the chat could not follow.
    f.write("edited", "two");
    f.write("made", "new");
    for path in ["gone", "link"] {
        fs::remove_file(f.at(path)).unwrap();
    }
    symlink("two", f.at("link")).unwrap();
    assert_eq!(f.files(), before);
    let restored = snapshots.restore(name, &plan, None).unwrap();
    f.write("edited", "by hand");
    f.write("made", "by hand");
    let failed = restored.undo().unwrap_err().to_string();
    // Of all four, it names those that stay and says why.
    assert!(failed.starts_with("2 of the 4 changed files"), "{failed}");
    assert!(failed.contains("made: somebody") && failed.contains("edited: somebody"));
    assert!(!failed.contains("gone"), "{failed}");
    let mut after = f.files();
    let mut left = before;
    for path in ["edited", "made"] {
        assert_eq!(after.remove(Path::new(path)).unwrap().1, b"by hand");
        left.remove(Path::new(path));
    }
    assert_eq!(after, left);
    let copies = failed.split_once("How they were is kept in ").unwrap().1;
    let copies = Path::new(copies.trim_end_matches('.'));
    assert_eq!(fs::read(copies.join("edited")).unwrap(), b"two");
    assert_eq!(fs::read(copies.join("made")).unwrap(), b"new");
}

#[test]
fn a_folder_git_does_not_have_or_works_in_is_refused() {
    let f = Fixture::new();
    f.write("a", "one");
    f.write(".gitignore", "out/\n");
    f.write("out/a", "one");
    let profile = f.root.path().join("profile");
    let refused = |folder: &Path| {
        let error = Snapshots::open(&profile, folder, soon()).err().unwrap();
        error.to_string()
    };
    assert!(refused(f.root.path()).contains("not in a Git repository"));
    assert!(refused(&f.at("out")).contains("ignores this folder"));
    let name = f.take();
    f.write(".git/index.lock", "");
    let busy = f.open().unwrap().plan(name).unwrap_err().to_string();
    assert!(busy.contains("Git is busy"), "{busy}");
    fs::remove_file(f.at(".git/index.lock")).unwrap();
    let gone = f.open().unwrap().plan(Uuid::new_v4()).unwrap_err();
    assert_eq!(gone.to_string(), GONE);
    // Out of time, and then it goes on.
    let late = Snapshots::open(&profile, &f.at(""), Instant::now());
    assert!(late.err().is_some_and(|e| e.kind() == ErrorKind::TimedOut));
    f.write("a", "two");
    assert_eq!(f.plan(name).put_back(), 1);
}

#[test]
fn a_linked_worktree_and_a_folder_inside_a_checkout_have_snapshots_of_their_own_files() {
    let f = Fixture::new();
    f.write("a", "one");
    f.write("sub/b", "one");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "One"]);
    f.git(&["worktree", "add", "-q", "../linked"]);
    let profile = f.root.path().join("profile");
    for (folder, file, beside) in [
        (f.root.path().join("linked"), "sub/b", "a"),
        (f.at("sub"), "b", "../a"),
    ] {
        let name = Uuid::new_v4();
        let snapshots = Snapshots::open(&profile, &folder, soon()).unwrap();
        snapshots.take(name).unwrap();
        fs::write(folder.join(file), "two").unwrap();
        let plan = snapshots.plan(name).unwrap();
        assert_eq!((plan.put_back(), plan.deleted()), (1, 0));
        fs::write(folder.join(beside), "two").unwrap();
        let in_it = !beside.starts_with("..");
        let plan = snapshots.plan(name).unwrap();
        assert_eq!(plan.put_back(), 1 + usize::from(in_it));
        snapshots.restore(name, &plan, None).unwrap().finish();
        assert_eq!(fs::read(folder.join(file)).unwrap(), b"one");
        assert_eq!(fs::read(folder.join(beside)).unwrap() == b"one", in_it);
    }
}

#[test]
fn an_object_the_user_s_repository_gave_up_is_noticed_before_a_file_is_touched() {
    let f = Fixture::new();
    f.write("a", "only staged");
    f.git(&["add", "a"]);
    let name = f.take();
    f.write("a", "two");
    f.git(&["add", "a"]);
    f.git(&["prune", "--expire=now"]);
    let gone = f.open().unwrap().plan(name).unwrap_err().to_string();
    assert_eq!(gone, GONE);
    let next = f.take();
    f.write("a", "three");
    f.restore(next);
    assert_eq!(fs::read(f.at("a")).unwrap(), b"two");
}

#[test]
fn snapshots_and_copies_that_nobody_needs_go() {
    let f = Fixture::new();
    f.write("a", "one");
    let (old, kept) = (f.take(), f.take());
    f.write("a", "two");
    let copies = f.restore(kept).unwrap();
    let other = f.root.path().join("other");
    fs::create_dir(&other).unwrap();
    git_in(&other, &["init", "-q"]);
    let profile = f.root.path().join("profile");
    drop(Snapshots::open(&profile, &other, soon()).unwrap());
    let places = || fs::read_dir(profile.join(FOLDER)).unwrap().count();
    let tidy = || f.open().unwrap().tidy(&BTreeSet::from([kept])).unwrap();
    tidy();
    assert_eq!(f.open().unwrap().plan(old).unwrap_err().to_string(), GONE);
    assert_eq!(f.plan(kept).put_back(), 0);
    assert!(copies.join("a").exists());
    assert_eq!(places(), 2);
    fs::remove_dir_all(&other).unwrap();
    let long_ago = SystemTime::now() - KEPT - Duration::from_secs(60);
    File::open(&copies).unwrap().set_modified(long_ago).unwrap();
    tidy();
    assert!(!copies.exists());
    assert_eq!(places(), 1);
}

#[test]
fn a_restored_file_is_open_to_nobody_new_and_has_no_special_bits() {
    let f = Fixture::new();
    let set = |path: &str, mode| {
        fs::set_permissions(f.at(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    // The mode then, the mode now if it is still there, and the restored one, with and without
    // what the snapshot says about modes.
    let files = [
        ("secret", 0o600, None, 0o600, 0o600),
        ("tool", 0o700, None, 0o700, 0o700),
        ("plain", 0o644, None, 0o644, 0o600),
        ("script", 0o755, None, 0o755, 0o700),
        ("owner-runs", 0o744, None, 0o744, 0o700),
        ("special", 0o6755, None, 0o755, 0o700),
        ("narrowed", 0o644, Some(0o600), 0o600, 0o600),
        ("widened", 0o600, Some(0o644), 0o600, 0o600),
        ("same", 0o644, Some(0o644), 0o644, 0o600),
        ("special-now", 0o755, Some(0o6755), 0o755, 0o700),
    ];
    let change = || {
        for (path, _, now, ..) in files {
            fs::remove_file(f.at(path)).unwrap();
            if let Some(now) = now {
                f.write(path, "two");
                set(path, now);
            }
        }
    };
    for (path, then, ..) in files {
        f.write(path, "one");
        set(path, then);
    }
    let name = f.take();
    let snapshots = f.open().unwrap();
    let reference = format!("{REFS}{name}");
    let old = snapshots.ask(&["ls-tree", &reference], &[]).unwrap();
    let old = String::from_utf8(old).unwrap();
    let old: String = old
        .split_inclusive('\n')
        .filter(|line| !line.ends_with("\tmodes\n"))
        .collect();
    assert_eq!(old.lines().count(), 2);

    change();
    let plan = snapshots.plan(name).unwrap();
    let restored = snapshots.restore(name, &plan, None).unwrap();
    for (path, .., expected, _) in files {
        assert_eq!(mode(&f.at(path)), expected, "{path}");
        assert_eq!(fs::read(f.at(path)).unwrap(), b"one");
    }
    let copies = snapshots.plan(name).unwrap().unfinished.unwrap();
    assert_eq!(mode(&copies.join("special-now")), 0o755);
    restored.undo().unwrap();
    for (path, _, now, ..) in files {
        match now {
            Some(now) => assert_eq!(mode(&f.at(path)), now & 0o777, "{path}"),
            None => assert!(!f.at(path).exists()),
        }
    }

    let old = snapshots.line(&["mktree"], old.as_bytes()).unwrap();
    snapshots
        .ask(&["update-ref", &reference, &old], &[])
        .unwrap();
    let plan = snapshots.plan(name).unwrap();
    snapshots.restore(name, &plan, None).unwrap().finish();
    for (path, .., expected) in files {
        assert_eq!(mode(&f.at(path)), expected, "{path}");
    }

    // Before it has its content, too.
    restore::create(&snapshots.dir, Path::new("fresh")).unwrap();
    assert_eq!(mode(&f.at("fresh")), 0o600);
}

#[test]
fn a_folder_that_is_made_again_keeps_out_whom_it_kept_out() {
    let f = Fixture::new();
    let set = |path: &str, mode| {
        fs::set_permissions(f.at(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    let mode = |path: &str| fs::metadata(f.at(path)).unwrap().permissions().mode() & 0o7777;
    let folders = [
        ("private", 0o700),
        ("private/open", 0o755),
        ("group", 0o750),
        ("plain", 0o755),
        ("swapped", 0o700),
        ("half", 0o750),
        ("fixed", 0o555),
    ];
    for (path, _) in folders {
        f.write(&format!("{path}/file"), "one");
        set(&format!("{path}/file"), 0o644);
    }
    for (path, mode) in folders {
        set(path, mode);
    }
    let name = f.take();

    set("fixed", 0o755);
    for path in ["private", "group", "plain", "swapped", "half", "fixed"] {
        fs::remove_dir_all(f.at(path)).unwrap();
    }
    // Someone else made these again, open to all.
    for path in ["swapped", "half"] {
        fs::create_dir(f.at(path)).unwrap();
        set(path, 0o755);
    }
    f.write("new/file", "two");
    set("new", 0o710);
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    let restored = snapshots.restore(name, &plan, None).unwrap();
    for (path, folder, file) in [
        ("private", 0o700, 0o644),
        ("private/open", 0o755, 0o644),
        ("group", 0o750, 0o644),
        ("plain", 0o755, 0o644),
        ("swapped", 0o755, 0o600),
        ("half", 0o755, 0o600),
        ("fixed", 0o755, 0o644),
    ] {
        assert_eq!(mode(path), folder, "{path}");
        assert_eq!(mode(&format!("{path}/file")), file, "{path}");
    }
    assert!(!f.at("new").exists());
    restored.undo().unwrap();
    assert_eq!(mode("new"), 0o710);
    assert!(!f.at("private").exists());

    // An older snapshot doesn't say how it was.
    let reference = format!("{REFS}{name}");
    let old = snapshots.ask(&["ls-tree", &reference], &[]).unwrap();
    let old = String::from_utf8(old).unwrap();
    let old = old.split_inclusive('\n');
    let old: String = old.filter(|line| !line.ends_with("\tmodes\n")).collect();
    let old = snapshots.line(&["mktree"], old.as_bytes()).unwrap();
    snapshots
        .ask(&["update-ref", &reference, &old], &[])
        .unwrap();
    let plan = snapshots.plan(name).unwrap();
    snapshots.restore(name, &plan, None).unwrap().finish();
    assert_eq!((mode("plain"), mode("plain/file")), (0o700, 0o600));
}

#[test]
fn a_workspace_that_was_private_keeps_what_was_in_it_private() {
    let f = Fixture::new();
    let set = |mode| fs::set_permissions(f.at(""), fs::Permissions::from_mode(mode)).unwrap();
    for path in ["gone", "folder/gone"] {
        f.write(path, "one");
        fs::set_permissions(f.at(path), fs::Permissions::from_mode(0o644)).unwrap();
    }
    set(0o700);
    let name = f.take();
    fs::remove_file(f.at("gone")).unwrap();
    fs::remove_file(f.at("folder/gone")).unwrap();
    set(0o755);
    f.restore(name);
    let mode = |path: &str| fs::metadata(f.at(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!(["gone", "folder/gone", ""].map(mode), [0o600, 0o600, 0o755]);
}

#[test]
fn a_restore_stays_in_its_folder_when_the_path_leads_elsewhere() {
    let f = Fixture::new();
    f.write("notes", "one");
    let name = f.take();
    f.write("notes", "two");
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    // Another account puts a link to a folder of the user in the workspace's place.
    let (moved, other) = (f.root.path().join("moved"), f.root.path().join("other"));
    fs::rename(f.at(""), &moved).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(other.join("notes"), "mine").unwrap();
    symlink(&other, f.root.path().join("work")).unwrap();
    snapshots.restore(name, &plan, None).unwrap().finish();
    assert_eq!(fs::read_to_string(moved.join("notes")).unwrap(), "one");
    assert_eq!(fs::read_to_string(other.join("notes")).unwrap(), "mine");
    assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
    let root = crate::canonical_path(f.root.path()).unwrap();
    symlink(&root, root.join("way")).unwrap();
    assert!(pin(&root.join("moved")).is_ok());
    assert!(pin(&root.join("work")).is_err() && pin(&root.join("way/moved")).is_err());

    // Nor does the snapshot take the permissions of what is there.
    let notes = moved.join("notes");
    fs::set_permissions(&notes, fs::Permissions::from_mode(0o600)).unwrap();
    let name = Uuid::new_v4();
    snapshots.take(name).unwrap();
    fs::remove_file(&notes).unwrap();
    let plan = snapshots.plan(name).unwrap();
    snapshots.restore(name, &plan, None).unwrap().finish();
    assert_eq!(
        notes.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn another_folder_at_the_same_path_has_no_snapshots() {
    let f = Fixture::new();
    f.write("notes", "one");
    let name = f.take();
    let store = |f: &Fixture| f.open().unwrap().place.clone();
    let first = store(&f);
    fs::rename(f.at(""), f.root.path().join("moved")).unwrap();
    fs::create_dir(f.at("")).unwrap();
    f.git(&["init", "-q"]);
    let error = f.open().unwrap().plan(name).unwrap_err().to_string();
    assert_eq!(error, GONE);
    f.open().unwrap().tidy(&BTreeSet::new()).unwrap();
    assert!(!first.exists());
    assert!(store(&f).exists());
}

#[test]
fn what_has_access_rules_is_left_alone() {
    use super::access::tests::admit;
    let f = Fixture::new();
    for path in ["file", "ruled", "later", "folder/file", "gone"] {
        f.write(path, "one");
    }
    admit(&f.at("ruled"));
    admit(&f.at("folder"));
    let name = f.take();
    for path in ["file", "ruled", "later", "folder/file"] {
        f.write(path, "two");
    }
    fs::remove_file(f.at("gone")).unwrap();
    admit(&f.at("later"));
    assert_eq!((f.plan(name).put_back(), f.plan(name).left), (2, 1));
    f.restore(name);
    let read = |path: &str| fs::read_to_string(f.at(path)).unwrap();
    let now = ["file", "gone", "ruled", "later", "folder/file"].map(read);
    assert_eq!(now, ["one", "one", "two", "two", "two"]);

    // Nor is anything, when the workspace has some.
    f.write("file", "three");
    fs::remove_file(f.at("gone")).unwrap();
    f.write("new", "three");
    let plan = f.plan(name);
    admit(&f.at(""));
    let before = f.files();
    let snapshots = f.open().unwrap();
    for error in [
        snapshots.plan(name).err().unwrap(),
        snapshots.restore(name, &plan, None).err().unwrap(),
        snapshots.take(Uuid::new_v4()).err().unwrap(),
    ] {
        assert!(error.to_string().contains("access rules"), "{error}");
    }
    assert_eq!(f.files(), before);
}

#[test]
fn a_profile_in_the_workspace_keeps_no_snapshots() {
    let f = Fixture::new();
    f.write(".gitignore", "/own/");
    // An agent can also put a link in its place, which leads out of the folder.
    let outside = f.root.path().join("outside");
    fs::create_dir_all(outside.join("profile")).unwrap();
    fs::create_dir(f.at("own")).unwrap();
    symlink(&outside, f.at("own/moved")).unwrap();
    symlink(f.at("own/moved"), f.root.path().join("link")).unwrap();
    for profile in [
        f.at("own/profile"),
        f.at("own/moved/profile"),
        f.at("own/../../outside/profile"),
        f.root.path().join("link/profile"),
    ] {
        let snapshots = Snapshots::open(&profile, &f.at(""), soon());
        let error = snapshots.err().unwrap();
        assert!(error.to_string().contains("own data"), "{error}");
    }
    // Another link leads there without the folder.
    let link = f.root.path().join("beside");
    symlink("work/../outside", &link).unwrap();
    assert!(Snapshots::open(&link.join("profile"), &f.at(""), soon()).is_err());
    fs::remove_file(&link).unwrap();
    symlink("./outside", &link).unwrap();
    drop(Snapshots::open(&link.join("profile"), &f.at(""), soon()).unwrap());
}

#[test]
fn git_data_that_other_accounts_can_change_gives_no_snapshot() {
    let f = Fixture::new();
    f.write("file", "one");
    f.git(&["add", "file"]);
    f.git(&["commit", "-qm", "One"]);
    f.git(&["worktree", "add", "-q", "../linked"]);
    let linked = f.root.path().join("linked");
    let open = |folder: &Path| Snapshots::open(&f.root.path().join("profile"), folder, soon());
    for (folder, path) in [
        (f.at(""), ".git"),
        (f.at(""), ".git/index"),
        (f.at(""), ".git/config"),
        (linked.clone(), ".git"),
        (linked.clone(), "../work/.git/worktrees/linked"),
        // Another folder could come in the place of that one.
        (linked.clone(), "../work/.git/worktrees"),
        (linked.clone(), "../work"),
        (linked.clone(), "../work/.git/config"),
        (linked.clone(), "../work/.git/worktrees/linked/index"),
    ] {
        drop(open(&folder).unwrap());
        let path = folder.join(path);
        let usual = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o777)).unwrap();
        let error = open(&folder).err().unwrap();
        assert!(error.to_string().contains("Git data"), "{path:?} {error}");
        fs::set_permissions(&path, usual).unwrap();
    }
    // What was looked at is what Git uses.
    let snapshots = open(&linked).unwrap();
    fs::write(linked.join(".git"), "gitdir: /elsewhere\n").unwrap();
    snapshots.take(Uuid::new_v4()).unwrap();
}

#[test]
fn what_other_accounts_can_change_is_left_alone() {
    let f = Fixture::new();
    let set = |path: &str, mode| {
        fs::set_permissions(f.at(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    for path in ["file", "shared/deep/file", "later/file", "open"] {
        f.write(path, "one");
    }
    set("shared", 0o777);
    set("open", 0o666);
    let name = f.take();
    for path in [
        "file",
        "shared/deep/file",
        "shared/new",
        "later/file",
        "open",
    ] {
        f.write(path, "two");
    }
    set("later", 0o777);
    let plan = f.plan(name);
    assert_eq!((plan.put_back(), plan.deleted(), plan.left), (1, 0, 1));
    f.restore(name);
    let read = |path: &str| fs::read_to_string(f.at(path)).unwrap();
    let now = [
        "file",
        "shared/deep/file",
        "shared/new",
        "later/file",
        "open",
    ]
    .map(read);
    assert_eq!(now, ["one", "two", "two", "two", "two"]);

    f.write("file", "three");
    let plan = f.plan(name);
    set("", 0o777);
    let snapshots = f.open().unwrap();
    for error in [
        snapshots.plan(name).err().unwrap(),
        snapshots.restore(name, &plan, None).err().unwrap(),
        snapshots.take(Uuid::new_v4()).err().unwrap(),
    ] {
        assert!(error.to_string().contains("can change"), "{error}");
    }
    assert_eq!(read("file"), "three");
}

#[test]
fn rights_of_a_group_are_not_given_to_another_one() {
    use access::Rights;
    use std::os::unix::fs::{MetadataExt, chown};
    let f = Fixture::new();
    let rights = |path: &str| {
        let rights = Rights::of(&File::open(f.at(path)).unwrap()).unwrap();
        (rights.mode, rights.group)
    };
    let set = |path: &str, mode| {
        fs::set_permissions(f.at(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    // Nobody but root may give a file to this one.
    let foreign = 54_321;
    for (mode, left) in [
        (0o640, 0o600),
        (0o664, 0o644),
        (0o604, 0o600),
        (0o644, 0o644),
        (0o751, 0o711),
    ] {
        f.write("foreign", "one");
        let file = File::open(f.at("foreign")).unwrap();
        let given = Rights {
            mode,
            group: foreign,
            downloaded: false,
        };
        given.give(&file).unwrap();
        assert_eq!(rights("foreign").0, left, "{mode:o}");
    }
    fs::remove_file(f.at("foreign")).unwrap();

    // Another group of the user, where there is one.
    let usual = fs::metadata(f.at("")).unwrap().gid();
    let mut groups = [0; 64];
    // SAFETY: the list has this many places.
    let count = unsafe { libc::getgroups(64, groups.as_mut_ptr()) };
    f.write("probe", "one");
    let other = groups[..count.max(0) as usize].iter().copied();
    let other = other
        .filter(|group| *group != usual)
        .find(|group| chown(f.at("probe"), None, Some(*group)).is_ok());
    fs::remove_file(f.at("probe")).unwrap();
    let Some(other) = other else { return };

    for path in ["gone", "folder/gone", "moved"] {
        f.write(path, "one");
        set(path, 0o640);
        chown(f.at(path), None, Some(other)).unwrap();
    }
    chown(f.at("folder"), None, Some(other)).unwrap();
    set("folder", 0o750);
    let name = f.take();
    fs::remove_file(f.at("gone")).unwrap();
    fs::remove_dir_all(f.at("folder")).unwrap();
    f.write("moved", "two");
    chown(f.at("moved"), None, Some(usual)).unwrap();
    f.restore(name);
    assert_eq!(rights("gone"), (0o640, other));
    assert_eq!(rights("folder"), (0o750, other));
    assert_eq!(rights("folder/gone"), (0o640, other));
    // The one group could read it then, the other one now.
    assert_eq!(rights("moved"), (0o600, usual));

    // The folder is there again, for another group.
    let name = f.take();
    f.write("folder/gone", "two");
    chown(f.at("folder"), None, Some(usual)).unwrap();
    f.restore(name);
    assert_eq!(rights("folder/gone").0, 0o600);
}

#[cfg(target_os = "macos")]
#[test]
fn a_download_that_comes_back_is_still_marked_as_one() {
    const MARK: &str = "com.apple.quarantine";
    let f = Fixture::new();
    for path in ["own", "gone", "changed", "app/tool"] {
        f.write(path, "one");
    }
    let marked = ["gone", "changed", "app", "app/tool"];
    for path in marked {
        xattr::set(f.at(path), MARK, b"0083;00000001;Safari;").unwrap();
    }
    let name = f.take();
    for path in ["own", "gone", "changed"] {
        fs::remove_file(f.at(path)).unwrap();
    }
    fs::remove_dir_all(f.at("app")).unwrap();
    f.write("changed", "two");
    f.restore(name);
    let is_marked = |path: &str| xattr::get(f.at(path), MARK).unwrap().is_some();
    assert!(marked.into_iter().all(is_marked) && !is_marked("own"));

    // Also when the files go back to what they were before a restore.
    fs::write(f.at("gone"), "two").unwrap();
    let snapshots = f.open().unwrap();
    let plan = snapshots.plan(name).unwrap();
    snapshots
        .restore(name, &plan, None)
        .unwrap()
        .undo()
        .unwrap();
    assert_eq!(fs::read_to_string(f.at("gone")).unwrap(), "two");
    assert!(is_marked("gone"));
}

#[test]
fn nothing_is_kept_where_the_profile_lets_another_account_in() {
    let f = Fixture::new();
    f.write("file", "one");
    fs::create_dir_all(f.root.path().join("profile")).unwrap();
    access::tests::admit(&f.root.path().join("profile"));
    assert!(
        f.open()
            .err()
            .is_some_and(|e| e.to_string().contains("Ruca's own data"))
    );
}

#[test]
fn a_store_that_others_can_read_or_replace_keeps_nothing() {
    let f = Fixture::new();
    f.write("file", "one");
    let store = f.open().unwrap().place;
    let above = store.parent().unwrap();
    for (folder, mode) in [
        // Only the store itself says who can read it, and only what it is in who can replace it.
        (store.as_path(), 0o755),
        (store.as_path(), 0o710),
        (above, 0o777),
        (above.parent().unwrap(), 0o757),
    ] {
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        let error = f.open().err().unwrap().to_string();
        assert!(error.contains("Ruca's own data"), "{folder:?} {error}");
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::set_permissions(above, fs::Permissions::from_mode(0o755)).unwrap();
    drop(f.open().unwrap());
    let moved = f.root.path().join("moved");
    fs::rename(above, &moved).unwrap();
    symlink(&moved, above).unwrap();
    assert!(f.open().is_err());
}

#[test]
fn a_folder_that_git_cannot_open_gives_no_snapshot() {
    let f = Fixture::new();
    f.write("file", "one");
    f.write("deep/closed/mine", "mine");
    let name = f.take();
    let set = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(f.at("deep/closed"), mode).unwrap();
    };
    set(0o000);
    let snapshots = f.open().unwrap();
    for error in [
        snapshots.take(Uuid::new_v4()).err().unwrap(),
        snapshots.plan(name).err().unwrap(),
    ] {
        assert!(error.to_string().contains("'deep/closed/'"), "{error}");
    }
    set(0o700);
    assert_eq!(snapshots.plan(name).unwrap().deleted(), 0);
    // Git doesn't look into what it ignores.
    set(0o000);
    f.write(".gitignore", "/deep/\n");
    let taken = snapshots.take(Uuid::new_v4());
    set(0o700);
    taken.unwrap();
}

#[test]
fn an_object_that_an_agent_replaced_is_not_put_back() {
    let f = Fixture::new();
    f.write("file", "bad");
    f.git(&["add", "file"]);
    f.git(&["commit", "-qm", "Bad"]);
    f.write("file", "one");
    f.git(&["commit", "-qam", "One"]);
    let object = |of: &str| {
        let id = f.git(&["rev-parse", of]);
        let id = git::git_line(&id).unwrap().to_owned();
        f.at(&format!(".git/objects/{}/{}", &id[..2], &id[2..]))
    };
    let name = f.take();
    f.write("file", "two");
    // The file itself, and the folder that names it.
    for (part, planned) in [("HEAD:file", true), ("HEAD^{tree}", false)] {
        let (good, bad) = (object(part), object(&part.replace("HEAD", "HEAD~")));
        let kept = fs::read(&good).unwrap();
        fs::remove_file(&good).unwrap();
        fs::copy(&bad, &good).unwrap();
        let snapshots = f.open().unwrap();
        let plan = snapshots.plan(name);
        assert_eq!(plan.is_ok(), planned, "{part}");
        let refused = match &plan {
            Ok(plan) => snapshots.restore(name, plan, None).err(),
            Err(e) => Some(invalid(e.to_string())),
        };
        assert_eq!(refused.unwrap().to_string(), GONE, "{part}");
        assert_eq!(fs::read(f.at("file")).unwrap(), b"two");
        fs::remove_file(&good).unwrap();
        fs::write(&good, kept).unwrap();
    }
    f.restore(name);
    assert_eq!(fs::read(f.at("file")).unwrap(), b"one");
}

#[test]
fn an_object_that_another_account_could_replace_is_not_borrowed() {
    let f = Fixture::new();
    f.write("file", "one");
    f.git(&["add", "file"]);
    f.git(&["commit", "-qm", "One"]);
    let object = |text: &str| {
        f.write("other", text);
        let id = f.git(&["hash-object", "-w", "other"]);
        fs::remove_file(f.at("other")).unwrap();
        let id = git::git_line(&id).unwrap();
        f.at(&format!(".git/objects/{}/{}", &id[..2], &id[2..]))
    };
    let (one, bad) = (object("one"), object("bad"));
    let late = access::keeps_others_out(&f.at(".git/objects"), Instant::now());
    assert!(late.is_err_and(|e| e.kind() == ErrorKind::TimedOut));
    let borrows = || {
        let store = fs::read_dir(f.root.path().join("profile").join(FOLDER)).unwrap();
        let store = store.flatten().map(|entry| entry.path());
        let mut lists = store.map(|at| fs::read(at.join("git/objects/info/alternates")).unwrap());
        !lists.next().unwrap().is_empty()
    };
    f.take();
    assert!(borrows());

    // As in a repository that a group shares: only the folder of this one object is open.
    let folder = one.parent().unwrap();
    let mode = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o777);
    let name = f.take();
    assert!(!borrows());
    fs::remove_file(&one).unwrap();
    fs::copy(&bad, &one).unwrap();
    f.write("file", "two");
    f.restore(name);
    assert_eq!(fs::read(f.at("file")).unwrap(), b"one");

    mode(0o755);
    f.open().unwrap();
    assert!(borrows());

    let alone = || access::keeps_others_out(&f.at(".git/objects"), soon()).unwrap();
    // Git goes on from there to a repository that nobody looked at.
    f.write(".git/objects/info/alternates", "/elsewhere\n");
    assert!(!alone());
    fs::remove_file(f.at(".git/objects/info/alternates")).unwrap();
    // macOS gives this one to every home folder.
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("/bin/chmod");
        command.args(["+a", "everyone deny delete"]).arg(f.at(""));
        assert!(command.status().unwrap().success());
    }
    assert!(alone());
    // Rules let an account in that the mode does not show, on the object and above it.
    access::tests::admit(&one);
    assert!(!alone());
    fs::remove_file(&one).unwrap();
    assert!(alone());
    access::tests::admit(&f.at(".git"));
    // On Linux the mode tells that these rules let nobody write.
    assert_eq!(alone(), cfg!(target_os = "linux"));
    fs::set_permissions(f.at(".git"), fs::Permissions::from_mode(0o770)).unwrap();
    assert!(!alone());
}

#[test]
fn specific_ignored_files_need_a_live_selection_and_safe_contents() -> io::Result<()> {
    let f = Fixture::new();
    f.write(".gitignore", "out/\n");
    f.write("out/note.txt", "before");
    f.write("out/other.txt", "other");
    f.write("out/key.txt", "password = example");
    let name = Uuid::new_v4();
    let mut snapshots = f.open()?;
    assert!(
        snapshots
            .review_file(&f.at("out/key.txt").canonicalize()?)
            .is_err()
    );
    let file = snapshots.review_file(&f.at("out/note.txt").canonicalize()?)?;
    assert!(file.module.is_none());
    snapshots.include(std::slice::from_ref(&file))?;
    snapshots.take(name)?;
    f.write("out/note.txt", "after");
    f.write("out/other.txt", "leave me");
    snapshots.include(&[])?;
    assert!(snapshots.plan(name)?.files.is_empty());
    snapshots.include(&[file])?;
    let plan = snapshots.plan(name)?;
    assert_eq!(plan.additional_changes().count(), 1);
    let undo = Uuid::new_v4();
    snapshots.restore(name, &plan, Some(undo))?.finish();
    assert_eq!(fs::read(f.at("out/note.txt"))?, b"before");
    assert_eq!(fs::read(f.at("out/other.txt"))?, b"leave me");
    let plan = snapshots.plan(undo)?;
    assert_eq!(plan.additional_changes().count(), 1);
    snapshots.restore(undo, &plan, None)?.finish();
    assert_eq!(fs::read(f.at("out/note.txt"))?, b"after");
    f.write("out/note.txt", "token=hidden");
    assert!(snapshots.plan(name).is_err());
    assert!(snapshots.take(Uuid::new_v4()).is_err());
    Ok(())
}

#[test]
fn a_selected_file_only_crosses_its_registered_submodule() -> io::Result<()> {
    let f = Fixture::new();
    for folder in ["module", "other"] {
        f.write(&format!("{folder}/note.txt"), "before");
        git_in(&f.at(folder), &["init", "-q"]);
        git_in(&f.at(folder), &["add", "note.txt"]);
        git_in(&f.at(folder), &["commit", "-qm", "initial"]);
    }
    f.git(&["add", "module"]);
    let mut snapshots = f.open()?;
    assert!(
        snapshots
            .review_file(&f.at("other/note.txt").canonicalize()?)
            .is_err()
    );
    let file = snapshots.review_file(&f.at("module/note.txt").canonicalize()?)?;
    assert_eq!(file.module.as_deref(), Some("module"));
    snapshots.include(&[file])?;
    let name = Uuid::new_v4();
    snapshots.take(name)?;
    f.write("module/note.txt", "after");
    let plan = snapshots.plan(name)?;
    assert_eq!(plan.additional_changes().count(), 1);
    snapshots.restore(name, &plan, None)?.finish();
    assert_eq!(fs::read(f.at("module/note.txt"))?, b"before");
    f.git(&["rm", "--cached", "-qf", "module"]);
    assert!(snapshots.plan(name).is_err());
    Ok(())
}
