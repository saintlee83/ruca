use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn git(path: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A file's path, the sides Git has of it (1 the base, 2 ours, 3 theirs), and its bytes on disk.
type File<'a> = (&'a str, &'a [u8], Option<&'a [u8]>);

/// The parts of a [`File`], the choices it is given and how its hint begins.
type Case<'a> = (&'a str, &'a [u8], Option<&'a [u8]>, &'a [&'a str], &'a str);

/// A repository in which each of the files is conflicted.
pub(crate) fn repository(root: &Path, files: &[File<'_>]) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    let repo = ruca_workspace::canonical_path(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"], "");
    git(&repo, &["config", "core.autocrlf", "false"], "");
    let blob = git(&repo, &["hash-object", "-w", "--stdin"], "a side\n");
    let mut index = String::new();
    for (path, sides, bytes) in files {
        for side in *sides {
            index += &format!("100644 {blob} {}\t{path}\0", *side as char);
        }
        if let Some(bytes) = bytes {
            fs::write(repo.join(path), bytes).unwrap();
        }
    }
    git(&repo, &["update-index", "-z", "--index-info"], &index);
    repo
}

/// Draws until something says `label`.
#[track_caller]
pub(crate) fn wait<S>(h: &mut Harness<'_, S>, label: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_all_by_label_contains(label).next().is_none() {
        assert!(Instant::now() < until, "nothing says {label}");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

pub(super) struct Page {
    pub review: ConflictReview,
    store: Store,
    /// Raised for a change in the worktree.
    pub state: u64,
    asked: Vec<Ask>,
}

pub(super) fn page(root: &Path, repo: &Path) -> Harness<'static, Page> {
    let h = Harness::builder()
        .with_size(egui::vec2(830., 420.))
        .build_state(
            |ctx, page: &mut Page| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let ask = page.review.show(ui, &page.store, page.state);
                    page.asked.extend(ask);
                });
            },
            Page {
                review: ConflictReview::open(repo),
                store: Store::new(root.join("state")),
                state: 0,
                asked: vec![],
            },
        );
    crate::configure_style(&h.ctx);
    h
}

const MARKERS: &[u8] = b"<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";

#[test]
fn what_git_says_is_shown_and_what_was_listed_stays() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"123", Some(MARKERS))]);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Accept Current");
    let index = fs::read(repo.join(".git/index")).unwrap();
    fs::write(repo.join(".git/index"), "not an index").unwrap();
    h.state_mut().state += 1;
    wait(&mut h, "Could not read the conflicts");
    h.get_by_label_contains("index file");
    h.get_by_label("1 unresolved conflicts");
    h.get_by_label("file  ·  Both modified");
    // Nothing is known of a worktree that was never read.
    let mut fresh = page(root.path(), &repo);
    wait(&mut fresh, "Could not read the conflicts");
    for h in [&h, &fresh] {
        assert!(h.query_by_label("All conflicts resolved").is_none());
    }
    // An act fails with the reason too, and the next look can go well again.
    h.get_by_label("Accept Current").click();
    h.run_steps(2);
    // An act that still ran would go well once the index is back.
    while h.state().review.acting {
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    assert_eq!(fs::read(repo.join("file")).unwrap(), MARKERS);
    fs::write(repo.join(".git/index"), index).unwrap();
    fresh.get_by_label("Refresh").click();
    wait(&mut fresh, "Accept Current");
    assert!(fresh.query_by_label_contains("Could not read").is_none());
}

#[test]
fn an_older_look_is_dropped_and_a_press_waits_for_the_one_before_it() {
    let root = tempfile::tempdir().unwrap();
    let files: &[File<'_>] = &[
        ("one", b"123", Some(MARKERS)),
        ("two", b"123", Some(MARKERS)),
    ];
    let repo = repository(root.path(), files);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Accept Current");
    let empty = || Look {
        now: BTreeMap::new(),
        shown: None,
    };
    // A look that ends after a newer one began says nothing any more.
    let (late, held) = std::sync::mpsc::channel::<()>();
    let ctx = h.ctx.clone();
    h.state_mut().review.job = Some(Job::start(&ctx, move || {
        let _ = held.recv();
        Ok((None, Ok(empty())))
    }));
    h.get_by_label("two  ·  Both modified").click();
    h.run_steps(2);
    drop(late);
    wait(&mut h, "Accept Current");
    h.get_by_label("2 unresolved conflicts");
    // While an act runs, neither a press nor a refresh takes its place.
    let (end, held) = std::sync::mpsc::channel::<()>();
    let review = &mut h.state_mut().review;
    review.acting = true;
    review.job = Some(Job::start(&ctx, move || {
        let _ = held.recv();
        Ok((Some(Err(io::Error::other("the first act"))), Ok(empty())))
    }));
    h.run_steps(2);
    h.get_by_label("Accept Current").click();
    h.get_by_label("Refresh").click();
    h.run_steps(3);
    let store = Store::new(root.path().join("state"));
    let act = Act::Resolve(Resolution::MarkResolved);
    h.state_mut().review.act(&ctx, &store, act);
    assert_eq!(fs::read(repo.join("two")).unwrap(), MARKERS);
    drop(end);
    wait(&mut h, "the first act");
    // What changed meanwhile was read after it.
    wait(&mut h, "2 unresolved conflicts");
    assert!(!h.state().review.acting);
}

#[test]
fn each_kind_of_conflict_offers_what_can_settle_it() {
    let root = tempfile::tempdir().unwrap();
    let text = Some(&b"text\n"[..]);
    let binary = Some(&b"\0\xff\n"[..]);
    let latin: &[u8] = b"caf\xe9\n<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";
    let spaced = "g sp \u{e9} \u{d55c}.txt";
    let cases: [Case<'_>; 11] = [
        (
            "deleted-by-them",
            b"12",
            text,
            &["Keep file", "Keep deleted"],
            "Deleted by the incoming side",
        ),
        (
            "deleted-by-us",
            b"13",
            text,
            &["Keep file", "Keep deleted"],
            "Deleted by the current side",
        ),
        (
            "deleted-gone",
            b"12",
            None,
            &["Keep deleted"],
            "Deleted by the incoming side",
        ),
        (
            "both-deleted",
            b"1",
            None,
            &["Keep deleted"],
            "Both sides deleted",
        ),
        (
            "renamed-by-us",
            b"2",
            text,
            &["Mark resolved"],
            "Only one side",
        ),
        ("both-added", b"23", Some(MARKERS), &[], ""),
        (
            "binary",
            b"123",
            binary,
            &["Mark resolved"],
            "Git could not combine",
        ),
        ("latin", b"123", Some(latin), &[], ""),
        ("gone", b"123", None, &[], ""),
        (
            "settled",
            b"123",
            text,
            &["Mark resolved"],
            "No conflict markers",
        ),
        (spaced, b"123", Some(MARKERS), &[], ""),
    ];
    let files = cases.map(|(path, sides, bytes, ..)| (path, sides, bytes));
    let repo = repository(root.path(), &files);
    let now = unmerged(&repo).unwrap();
    assert_eq!(now.len(), files.len());
    for (path, _, _, choices, hint) in cases {
        let shown = Shown::read(&repo, path, now.get(path)).unwrap();
        let offered: Vec<_> = shown.choices().map(|(label, _)| label).collect();
        assert_eq!(offered, choices, "{path}");
        assert!(shown.hint().starts_with(hint), "{path}: {}", shown.hint());
    }
    let read = |path: &str| Shown::read(&repo, path, now.get(path)).unwrap();
    assert_eq!(read(spaced).text.unwrap().1.len(), 1);
    assert!(read("latin").marked);
    assert!(read("gone").text.unwrap_err().contains("git rm"));
    // Each choice does what it says.
    let store = Store::new(root.path().join("state"));
    for path in ["deleted-by-them", "both-deleted", "binary"] {
        let shown = read(path);
        let (_, last) = shown.choices().last().unwrap();
        Act::Resolve(last).run(&store, &repo, &shown).unwrap();
    }
    let left = unmerged(&repo).unwrap();
    assert_eq!(left.len(), files.len() - 3);
    assert!(!repo.join("deleted-by-them").exists());
    assert!(git(&repo, &["ls-files", "binary"], "").contains("binary"));
}

#[test]
fn a_submodule_in_conflict_says_how_it_is_settled() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[]);
    let id = "1".repeat(40);
    let index = format!("160000 {id} 2\tsub\n160000 {} 3\tsub\n", "2".repeat(40));
    git(&repo, &["update-index", "--index-info"], &index);
    fs::create_dir(repo.join("sub")).unwrap();
    let mut h = page(root.path(), &repo);
    wait(&mut h, "about a submodule");
    h.get_by_label("1 unresolved conflicts");
    for label in ["Mark resolved", "Keep file", "Open file"] {
        assert!(h.query_by_label(label).is_none(), "{label}");
    }
}

#[test]
fn a_file_that_changed_since_it_was_shown_is_left_alone() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"123", Some(MARKERS))]);
    let store = Store::new(root.path().join("state"));
    let shown = Shown::read(&repo, "file", unmerged(&repo).unwrap().get("file")).unwrap();
    let region = shown.text.as_ref().unwrap().1[0].clone();
    let edited = [MARKERS, b"more\n"].concat();
    fs::write(repo.join("file"), &edited).unwrap();
    let act = Act::Settle(region.clone(), Take::Current);
    let refused = act.run(&store, &repo, &shown).unwrap_err().to_string();
    assert!(refused.contains("Nothing was done"), "{refused}");
    assert_eq!(fs::read(repo.join("file")).unwrap(), edited);
    // Neither is one whose merge ended meanwhile, however its text looks.
    fs::write(repo.join("file"), MARKERS).unwrap();
    git(&repo, &["read-tree", "--empty"], "");
    let act = Act::Settle(region, Take::Current);
    assert!(act.run(&store, &repo, &shown).is_err());
    assert_eq!(fs::read(repo.join("file")).unwrap(), MARKERS);
}

#[test]
fn the_page_follows_a_merge_that_ends_outside_ruca() {
    let root = tempfile::tempdir().unwrap();
    let files: &[File<'_>] = &[
        ("deleted", b"12", Some(b"mine\n")),
        ("file", b"123", Some(b"done\n")),
    ];
    let repo = repository(root.path(), files);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Keep deleted");
    h.get_by_label("Keep deleted").click();
    wait(&mut h, "This file was deleted");
    h.get_by_label("1 unresolved conflicts");
    assert!(!repo.join("deleted").exists());
    assert!(
        h.state()
            .asked
            .iter()
            .any(|ask| matches!(ask, Ask::Changed))
    );
    h.get_by_label("file  ·  Both modified").click();
    wait(&mut h, "Mark resolved");
    git(&repo, &["read-tree", "--empty"], "");
    h.state_mut().state += 1;
    wait(&mut h, "All conflicts resolved");
    assert!(h.query_by_label("Mark resolved").is_none());
    // The next commit of a rebase can stop at the same file in another way.
    let blob = git(&repo, &["hash-object", "-w", "--stdin"], "a side\n");
    let index = format!("100644 {blob} 1\tfile\n100644 {blob} 2\tfile\n");
    git(&repo, &["update-index", "--index-info"], &index);
    h.state_mut().state += 1;
    wait(&mut h, "file  ·  Deleted by the incoming side");
    h.get_by_label("Keep file");
}

#[test]
fn a_long_list_of_files_scrolls() {
    let root = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..60).map(|at| format!("file-{at:02}")).collect();
    let files: Vec<File<'_>> = (names.iter())
        .map(|name| (name.as_str(), &b"123"[..], Some(MARKERS)))
        .collect();
    let repo = repository(root.path(), &files);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "file-59");
    let place = |h: &Harness<'_, Page>| h.get_by_label("file-59  ·  Both modified").rect();
    assert!(place(&h).top() > 420.);
    h.input_mut().events.extend([
        egui::Event::PointerMoved(egui::pos2(60., 200.)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -5000.),
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    h.run_steps(30);
    assert!(place(&h).bottom() < 420.);
}

#[test]
fn a_conflict_is_read_and_settled_with_either_side_or_both() {
    let text = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> feature\nz\n";
    let found = split(text, WIDTH).found;
    assert_eq!(
        found,
        [Region {
            start: 1,
            end: 5,
            current: "mine\n".into(),
            incoming: "theirs\n".into(),
            names: ["HEAD".into(), "feature".into()],
        }]
    );
    assert_eq!(settle(text, &found[0], Take::Current), "a\nmine\nz\n");
    assert_eq!(settle(text, &found[0], Take::Incoming), "a\ntheirs\nz\n");
    assert_eq!(settle(text, &found[0], Take::Both), "a\nmine\ntheirs\nz\n");
    // A diff3 base is left out of both sides.
    let base = "<<<<<<< HEAD\nmine\n||||||| base\nold\n=======\ntheirs\n>>>>>>> x\n";
    assert_eq!(split(base, WIDTH).found[0].current, "mine\n");
}

/// Gives a conflicted file other sides than [`repository`] does.
#[test]
fn in_a_rebase_your_own_commit_has_the_name_of_your_branch() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[]);
    for (key, value) in [("user.name", "t"), ("user.email", "t@example.invalid")] {
        git(&repo, &["config", key, value], "");
    }
    let commit = |text: &str| {
        fs::write(repo.join("file"), format!("{text}\n")).unwrap();
        git(&repo, &["add", "file"], "");
        git(&repo, &["commit", "-qm", text], "");
    };
    commit("base");
    git(&repo, &["switch", "-qc", "topic"], "");
    commit("my work");
    git(&repo, &["switch", "-q", "main"], "");
    commit("their work");
    let mut rebase = Command::new("git");
    rebase.current_dir(&repo).args(["rebase", "main", "topic"]);
    assert!(!rebase.output().unwrap().status.success());
    let mut h = page(root.path(), &repo);
    // Git calls these HEAD, which is not what was checked out, and the commit.
    wait(&mut h, "Accept Current: main");
    h.get_by_label("Current: main");
    h.get_by_label("Incoming: topic");
    h.get_by_label_contains("Incoming is topic, your commit that is moved:");
    h.get_by_label("Accept Incoming: topic").click();
    wait(&mut h, "Mark resolved");
    let kept = fs::read_to_string(repo.join("file")).unwrap();
    assert_eq!(kept, "my work\n");
}

fn set_sides(repo: &Path, path: &str, sides: &[(u8, &str)]) {
    let mut index = String::new();
    for (side, text) in sides {
        let blob = git(repo, &["hash-object", "-w", "--stdin"], text);
        index += &format!("100644 {blob} {}\t{path}\0", *side as char);
    }
    git(repo, &["update-index", "-z", "--index-info"], &index);
}

fn look(repo: &Path, path: &str) -> (usize, Vec<&'static str>) {
    let shown = Shown::read(repo, path, unmerged(repo).unwrap().get(path)).unwrap();
    let offered = shown.choices().map(|(label, _)| label).collect();
    (shown.text.unwrap().1.len(), offered)
}

#[test]
fn a_file_that_can_be_split_in_two_ways_is_left_to_an_editor() {
    let root = tempfile::tempdir().unwrap();
    // As Git writes two headings of seven letters.
    let headings =
        "<<<<<<< HEAD\nWelcome\n=======\nours\n=======\nInstall\n=======\ntheirs\n>>>>>>> side\n";
    let base = "<<<<<<< a\nmine\n||||||| b\nold\n||||||| b\n=======\ntheirs\n>>>>>>> c\n";
    let files: &[File<'_>] = &[
        ("bars", b"123", Some(base.as_bytes())),
        ("example", b"123", Some(MARKERS)),
        ("headings", b"123", Some(headings.as_bytes())),
        ("loose end", b"123", Some(b"text\n>>>>>>> side\n")),
    ];
    let repo = repository(root.path(), files);
    // The text of a side explains conflicts, so nobody can tell its lines from Git's.
    let example = String::from_utf8(MARKERS.to_vec()).unwrap();
    set_sides(&repo, "example", &[(b'2', &example), (b'3', "other\n")]);
    for (path, ..) in files {
        assert_eq!(look(&repo, path), (0, vec![]), "{path}");
    }
    // The editor still finds the place.
    assert_eq!(split(headings, WIDTH).found.len(), 1);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "cannot be sure where");
    h.get_by_label("Open file");
    for label in ["Accept Current", "Accept Both", "Mark resolved"] {
        assert!(h.query_by_label(label).is_none(), "{label}");
    }
}

#[test]
fn markers_have_the_width_the_project_gives_them() {
    let root = tempfile::tempdir().unwrap();
    let narrow = b"<<<<< a\nmine\n=====\ntheirs\n>>>>> b\n";
    let example = String::from_utf8(MARKERS.to_vec()).unwrap();
    let [open, middle, close] = ["<", "=", ">"].map(|mark| mark.repeat(32));
    let wide = format!("{example}{open} a\nmine\n{middle}\ntheirs\n{close} b\n");
    let files: &[File<'_>] = &[
        ("latin", b"123", Some(b"\xe9\n<<<<< a\n")),
        ("narrow", b"123", Some(narrow)),
        ("wide", b"123", Some(wide.as_bytes())),
    ];
    let repo = repository(root.path(), files);
    let sides = [b'1', b'2', b'3'].map(|side| (side, example.as_str()));
    set_sides(&repo, "wide", &sides);
    let sizes = "wide conflict-marker-size=32\nnarrow conflict-marker-size=5\nlatin conflict-marker-size=5\n";
    fs::write(repo.join(".gitattributes"), sizes).unwrap();
    assert_eq!(look(&repo, "narrow"), (1, vec![]));
    assert_eq!(look(&repo, "wide"), (1, vec![]));
    let latin = unmerged(&repo).unwrap();
    assert!(
        Shown::read(&repo, "latin", latin.get("latin"))
            .unwrap()
            .marked
    );
    // The example is text of the file, and stays without being in the way.
    let store = Store::new(root.path().join("state"));
    let shown = Shown::read(&repo, "wide", unmerged(&repo).unwrap().get("wide")).unwrap();
    let region = shown.text.as_ref().unwrap().1[0].clone();
    let act = Act::Settle(region, Take::Both);
    act.run(&store, &repo, &shown).unwrap();
    let settled = fs::read_to_string(repo.join("wide")).unwrap();
    assert_eq!(settled, format!("{example}mine\ntheirs\n"));
    assert_eq!(look(&repo, "wide"), (0, vec!["Mark resolved"]));
    // A size that came with the merge is not the one Git wrote its markers in.
    set_sides(&repo, "wide", &sides.map(|(side, _)| (side, "a side\n")));
    assert_eq!(look(&repo, "wide"), (0, vec![]));
}

#[test]
fn bytes_that_are_not_shown_are_not_deleted_once_they_changed() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("picture", b"12", Some(b"\0old\xff"))]);
    let store = Store::new(root.path().join("state"));
    let shown = Shown::read(&repo, "picture", unmerged(&repo).unwrap().get("picture")).unwrap();
    fs::write(repo.join("picture"), b"\0newer\xff").unwrap();
    let act = Act::Resolve(Resolution::KeepDeletion);
    let refused = act.run(&store, &repo, &shown).unwrap_err().to_string();
    assert!(refused.contains("Nothing was done"), "{refused}");
    assert_eq!(fs::read(repo.join("picture")).unwrap(), b"\0newer\xff");
}

#[test]
fn the_keyboard_stays_on_a_button_through_a_press() {
    let root = tempfile::tempdir().unwrap();
    let twice = [MARKERS, MARKERS].concat();
    let repo = repository(root.path(), &[("file", b"123", Some(&twice))]);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Conflict 2 of 2");
    h.get_all_by_label("Accept Current").next().unwrap().focus();
    h.run_steps(2);
    let focused = h.ctx.memory(|m| m.focused());
    assert!(focused.is_some());
    for left in ["Conflict 1 of 1", "Mark resolved"] {
        assert_eq!(h.ctx.memory(|m| m.focused()), focused);
        h.key_press(egui::Key::Enter);
        wait(&mut h, left);
    }
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"mine\nmine\n");
}

/// A window with a review whose act takes a while, and then writes the file.
fn acting(root: &Path) -> io::Result<(Harness<'static, Desktop>, PathBuf, PathBuf)> {
    let mut h = crate::tests::window(root)?;
    let workspace = h.state().workspace.clone().unwrap();
    let written = root.join("written");
    let to = written.clone();
    let mut review = ConflictReview::open(&workspace);
    review.acting = true;
    review.job = Some(Job::start(&h.ctx, move || {
        std::thread::sleep(Duration::from_millis(400));
        fs::write(to, "done")?;
        Err(io::Error::other("ended"))
    }));
    let reviews = &mut h.state_mut().conflict_reviews;
    reviews.insert(workspace.clone(), review);
    Ok((h, workspace, written))
}

#[test]
fn the_window_closes_after_what_is_being_settled() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, written) = acting(root.path())?;
    eframe::App::on_exit(h.state_mut(), None);
    assert_eq!(fs::read_to_string(written)?, "done");
    Ok(())
}

#[test]
fn opening_the_conflicts_again_keeps_what_is_being_settled() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace, _) = acting(root.path())?;
    let app = h.state_mut();
    app.open_conflicts(&workspace);
    assert!(app.conflict_reviews.contains_key(&workspace));
    // One that only reads is read anew.
    app.conflict_reviews.get_mut(&workspace).unwrap().acting = false;
    app.open_conflicts(&workspace);
    assert!(app.conflict_reviews.is_empty());
    Ok(())
}
