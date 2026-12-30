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

/// Waits until no frame asks for another one at once.
#[track_caller]
pub(crate) fn rests<S>(h: &mut Harness<'_, S>) {
    let until = Instant::now() + Duration::from_secs(60);
    let at_once = Duration::from_millis(200);
    while h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay < at_once {
        assert!(Instant::now() < until, "{:?}", h.ctx.repaint_causes());
        h.run_steps(1);
    }
}

/// A window with the review of the repository in front.
pub(crate) fn window(root: &Path, repo: &Path) -> Harness<'static, Desktop> {
    let store = Store::new(root.join("state"));
    store.add(repo).unwrap();
    let mut app = Desktop::new(store).unwrap();
    (app.sidebar_open, app.right_sidebar_open) = (false, false);
    app.settings.autosave = false;
    let tabs = crate::tabs::Tabs::new(vec![Tab::Chat, Tab::Conflicts], 1);
    app.benches.insert(repo.to_owned(), tabs);
    let h = Harness::builder()
        .with_size(egui::vec2(1100., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h
}

/// The text of a file as it is edited in the window.
pub(crate) fn text<'a>(h: &'a Harness<'_, Desktop>, file: &str) -> &'a str {
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    let doc = documents.iter().find(|doc| doc.path == Path::new(file));
    &doc.unwrap_or_else(|| panic!("{file} is not open")).text
}

/// The conflicts of a file that can be settled.
fn found(shown: &Shown) -> Vec<Region> {
    let text = shown.text.as_ref().unwrap();
    let found = shown.rule.as_ref().and_then(|rule| rule.find(text));
    found.unwrap_or_default()
}

pub(super) struct Page {
    pub review: ConflictReview,
    store: Store,
    explorer: Explorer,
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
                    let ask = (page.review).show(ui, &page.store, &mut page.explorer, page.state);
                    page.asked.extend(ask);
                });
            },
            Page {
                review: ConflictReview::open(repo),
                store: Store::new(root.join("state")),
                explorer: Explorer::open(repo).unwrap(),
                state: 0,
                asked: vec![],
            },
        );
    crate::configure_style(&h.ctx);
    h
}

const MARKERS: &[u8] = b"<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";

#[test]
fn refresh_goes_on_in_another_row_where_the_bar_is_narrow() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"12", Some(b"text\n"))]);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Keep deleted");
    let bar = |h: &Harness<'_, Page>| {
        let count = h.get_by_label("1 unresolved conflict").rect();
        let taken = h.get_by_label_contains("Snapshot captured").rect();
        (count, taken, h.get_by_label("Refresh").rect())
    };
    let whole = bar(&h).2.size();
    for wide in (240..=830).step_by(10) {
        h.set_size(egui::vec2(wide as f32, 420.));
        h.run_steps(5);
        let (count, taken, refresh) = bar(&h);
        assert!(
            h.ctx.screen_rect().contains_rect(refresh),
            "{wide}: {refresh:?}"
        );
        assert_eq!(refresh.size(), whole, "{wide}");
        for text in [count, taken] {
            // A text that goes on in the next row reaches over the whole width.
            let beside = text.intersect(refresh);
            assert!(
                beside.width() < 1. || beside.height() < 1. || text.bottom() - text.top() > 40.,
                "{wide}: {text:?} and {refresh:?}"
            );
        }
    }
}

#[test]
fn what_git_says_is_shown_and_what_was_listed_stays() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"12", Some(b"text\n"))]);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Keep deleted");
    let index = fs::read(repo.join(".git/index")).unwrap();
    fs::write(repo.join(".git/index"), "not an index").unwrap();
    h.state_mut().state += 1;
    wait(&mut h, "Could not read the conflicts");
    h.get_by_label_contains("index file");
    h.get_by_label("1 unresolved conflict");
    h.get_by_label("file  ·  Deleted by the incoming side");
    // Nothing is known of a worktree that was never read.
    let mut fresh = page(root.path(), &repo);
    wait(&mut fresh, "Could not read the conflicts");
    for h in [&h, &fresh] {
        assert!(h.query_by_label("All conflicts resolved").is_none());
    }
    // An act fails with the reason too, and the next look can go well again.
    h.get_by_label("Keep deleted").click();
    h.run_steps(2);
    // An act that still ran would go well once the index is back.
    while h.state().review.acting {
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"text\n");
    fs::write(repo.join(".git/index"), index).unwrap();
    fresh.get_by_label("Refresh").click();
    wait(&mut fresh, "Keep deleted");
    assert!(fresh.query_by_label_contains("Could not read").is_none());
}

#[test]
fn a_folder_where_the_file_was_has_to_go_before_anything_is_decided() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"12", None)]);
    fs::create_dir(repo.join("file")).unwrap();
    let mut h = page(root.path(), &repo);
    wait(&mut h, "move the folder away or give it another name");
    assert!(h.query_by_label("Keep deleted").is_none());
    assert!(h.query_by_label_contains("Decide whether").is_none());
    fs::rename(repo.join("file"), repo.join("folder")).unwrap();
    h.get_by_label("Refresh").click();
    wait(&mut h, "Keep deleted");
}

#[test]
fn an_older_look_is_dropped_and_a_press_waits_for_the_one_before_it() {
    let root = tempfile::tempdir().unwrap();
    let files: &[File<'_>] = &[
        ("one", b"12", Some(b"one\n")),
        ("two", b"12", Some(b"two\n")),
    ];
    let repo = repository(root.path(), files);
    let mut h = page(root.path(), &repo);
    wait(&mut h, "Keep deleted");
    let empty = || Look {
        now: BTreeMap::new(),
        shown: None,
        document: None,
    };
    // A look that ends after a newer one began says nothing any more.
    let (late, held) = std::sync::mpsc::channel::<()>();
    let ctx = h.ctx.clone();
    h.state_mut().review.job = Some(Job::start(&ctx, move || {
        let _ = held.recv();
        Ok((None, Ok(empty())))
    }));
    h.get_by_label("two  ·  Deleted by the incoming side")
        .click();
    h.run_steps(2);
    drop(late);
    wait(&mut h, "Keep deleted");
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
    h.get_by_label("Keep deleted").click();
    h.get_by_label("Refresh").click();
    h.run_steps(3);
    let store = Store::new(root.path().join("state"));
    (h.state_mut().review).act(&ctx, &store, Resolution::KeepDeletion);
    assert_eq!(fs::read(repo.join("two")).unwrap(), b"two\n");
    drop(end);
    wait(&mut h, "the first act");
    let left = |name: &str| h.get_by_label(name).rect().left();
    assert_eq!(left("the first act"), left("0 unresolved conflicts"));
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
        ("gone", b"123", None, &["Keep deleted"], "Both sides have"),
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
        let shown = Shown::read(&repo, path, now.get(path)).unwrap().0;
        let offered: Vec<_> = shown.choices().map(|(label, _)| label).collect();
        assert_eq!(offered, choices, "{path}");
        assert!(shown.hint().starts_with(hint), "{path}: {}", shown.hint());
    }
    let read = |path: &str| Shown::read(&repo, path, now.get(path)).unwrap().0;
    assert_eq!(found(&read(spaced)).len(), 1);
    assert!(read("latin").marked);
    // Each choice does what it says.
    let store = Store::new(root.path().join("state"));
    for path in ["deleted-by-them", "both-deleted", "binary", "gone"] {
        let shown = read(path);
        let (_, last) = shown.choices().last().unwrap();
        run(&store, &repo, &shown, last).unwrap();
    }
    let left = unmerged(&repo).unwrap();
    assert_eq!(left.len(), files.len() - 4);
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
    h.get_by_label("1 unresolved conflict");
    for label in ["Mark resolved", "Keep file", "Open file"] {
        assert!(h.query_by_label(label).is_none(), "{label}");
    }
}

#[test]
fn a_file_that_changed_since_it_was_shown_is_left_alone() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"12", Some(b"text\n"))]);
    let store = Store::new(root.path().join("state"));
    let shown = Shown::read(&repo, "file", unmerged(&repo).unwrap().get("file"));
    let shown = shown.unwrap().0;
    let settle = || run(&store, &repo, &shown, Resolution::KeepDeletion);
    fs::write(repo.join("file"), "text\nmore\n").unwrap();
    let refused = settle().unwrap_err().to_string();
    assert!(refused.contains("Nothing was done"), "{refused}");
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"text\nmore\n");
    // Neither is one whose merge ended meanwhile, however its text looks.
    fs::write(repo.join("file"), "text\n").unwrap();
    git(&repo, &["read-tree", "--empty"], "");
    assert!(settle().is_err());
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"text\n");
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
    h.get_by_label("1 unresolved conflict");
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

pub(super) fn settled(text: &str, region: &Region, take: Take) -> String {
    let (place, kept) = settle(text, region, take);
    let mut text = text.to_owned();
    text.replace_range(place, &kept);
    text
}

#[test]
fn a_conflict_is_read_and_settled_with_either_side_or_both() {
    let text = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> feature\nz\n";
    let found = split(text, WIDTH).found;
    assert_eq!(
        found,
        [Region {
            start: 1,
            base: None,
            middle: 3,
            end: 5,
            names: ["HEAD".into(), "feature".into()],
        }]
    );
    assert_eq!(settled(text, &found[0], Take::Current), "a\nmine\nz\n");
    assert_eq!(settled(text, &found[0], Take::Incoming), "a\ntheirs\nz\n");
    assert_eq!(settled(text, &found[0], Take::Both), "a\nmine\ntheirs\nz\n");
    // A diff3 base is left out of both sides.
    let base = "<<<<<<< HEAD\nmine\n||||||| base\nold\n=======\ntheirs\n>>>>>>> x";
    let region = &split(base, WIDTH).found[0];
    assert_eq!(region.base, Some(2));
    assert_eq!(settled(base, region, Take::Both), "mine\ntheirs\n");
    // An empty side leaves nothing.
    let none = "a\n<<<<<<< x\n=======\ntheirs\n>>>>>>> y\nz";
    let region = &split(none, WIDTH).found[0];
    assert_eq!(settled(none, region, Take::Current), "a\nz");
}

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
    let mut h = window(root.path(), &repo);
    // Git calls these HEAD, which is not what was checked out, and the commit.
    wait(&mut h, "Accept Current: main");
    h.get_by_label("Current: main");
    h.get_by_label("Incoming: topic");
    h.get_by_label_contains("Incoming is topic, your commit that is moved:");
    h.get_by_label("Accept Incoming: topic").click();
    wait(&mut h, "Save and mark as resolved");
    assert_eq!(text(&h, "file"), "my work\n");
}

/// Gives a conflicted file other sides than [`repository`] does.
fn set_sides(repo: &Path, path: &str, sides: &[(u8, &str)]) {
    let mut index = String::new();
    for (side, text) in sides {
        let blob = git(repo, &["hash-object", "-w", "--stdin"], text);
        index += &format!("100644 {blob} {}\t{path}\0", *side as char);
    }
    git(repo, &["update-index", "-z", "--index-info"], &index);
}

fn look(repo: &Path, path: &str) -> (usize, Vec<&'static str>) {
    let shown = Shown::read(repo, path, unmerged(repo).unwrap().get(path));
    let shown = shown.unwrap().0;
    let offered = shown.choices().map(|(label, _)| label).collect();
    (found(&shown).len(), offered)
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
    let mut h = window(root.path(), &repo);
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
            .0
            .marked
    );
    // The example is text of the file, and stays without being in the way.
    let shown = Shown::read(&repo, "wide", unmerged(&repo).unwrap().get("wide"));
    let shown = shown.unwrap().0;
    let done = settled(&wide, &found(&shown)[0], Take::Both);
    assert_eq!(done, format!("{example}mine\ntheirs\n"));
    assert_eq!(shown.rule.unwrap().find(&done), Some(vec![]));
    fs::write(repo.join("wide"), done).unwrap();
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
    let look = Look::with_wait(&repo, None, |_| panic!("binary files are not locked")).unwrap();
    let shown = look.shown.unwrap();
    fs::write(repo.join("picture"), b"\0newer\xff").unwrap();
    let refused = run(&store, &repo, &shown, Resolution::KeepDeletion);
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("Nothing was done"), "{refused}");
    assert_eq!(fs::read(repo.join("picture")).unwrap(), b"\0newer\xff");
}

#[test]
fn the_keyboard_stays_on_a_button_through_a_press() {
    let root = tempfile::tempdir().unwrap();
    let twice = [MARKERS, MARKERS].concat();
    let repo = repository(root.path(), &[("file", b"123", Some(&twice))]);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 2 of 2");
    h.get_all_by_label("Accept Current").next().unwrap().focus();
    h.run_steps(2);
    let focused = h.ctx.memory(|m| m.focused());
    assert!(focused.is_some());
    for left in ["Conflict 1 of 1", "Save and mark as resolved"] {
        assert_eq!(h.ctx.memory(|m| m.focused()), focused);
        h.key_press(egui::Key::Enter);
        wait(&mut h, left);
    }
    assert_eq!(text(&h, "file"), "mine\nmine\n");
    // Nor has the text to be clicked for the keys that take it back.
    for left in ["Conflict 1 of 1", "Conflict 2 of 2"] {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        wait(&mut h, left);
    }
    assert_eq!(text(&h, "file").as_bytes(), twice);
    assert_eq!(fs::read(repo.join("file")).unwrap(), twice);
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

#[test]
fn a_tab_that_has_not_opened_its_file_yet_and_the_review_have_one_text() {
    // The first time no other file could be opened, and the second time the tab could not open
    // this one, because it was away.
    for away in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let repo = repository(root.path(), &[("file", b"123", Some(MARKERS))]);
        let mut explorer = Explorer::open(&repo).unwrap();
        let file = Path::new("file");
        if away {
            fs::remove_file(repo.join(file)).unwrap();
        }
        explorer.expect(file.into());
        if !away {
            for other in 1..crate::explorer::MAX_DOCUMENTS {
                explorer.expect(format!("other-{other}").into());
            }
            assert!(explorer.full());
        } else {
            explorer.open_expected(file);
            assert!(explorer.why_not_open(file).is_some());
            fs::write(repo.join(file), MARKERS).unwrap();
        }
        let look = Look::take(&repo, None).unwrap();
        let mut review = ConflictReview::open(&repo);
        review.shown = look.shown;
        review.take_in(&mut explorer, look.document);
        assert_eq!(review.file.as_deref(), Some(file));
        // The tab comes into view.
        assert!(!explorer.expects(file));
        explorer.open_expected(file);
        let open: Vec<_> = explorer.documents.iter().map(|doc| &doc.path).collect();
        assert_eq!(open, [file], "away: {away}");
    }
}

/// Puts another text into the first file that is open, as an edit does.
fn write(h: &mut Harness<'_, Desktop>, text: &str) {
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[0].text = text.into();
    h.run_steps(4);
}

#[test]
fn a_line_that_is_left_from_between_the_sides_is_no_end_of_a_conflict() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"123", Some(MARKERS))]);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    for left in ["=======", "||||||| base"] {
        write(&mut h, &format!("mine\n{left}\ntheirs\n"));
        h.get_by_label_contains("cannot be sure where");
        for label in ["No conflict markers are left", "Save and mark as resolved"] {
            assert!(
                h.query_by_label_contains(label).is_none(),
                "{left}: {label}"
            );
        }
        write(&mut h, "mine\ntheirs\n");
        h.get_by_label("Save and mark as resolved");
    }
    // A heading of a side is one of the file's own lines, and only as often as the side has it.
    let title = "Welcome\n=======\n";
    set_sides(&repo, "file", &[(b'2', title), (b'3', "theirs\n")]);
    write(&mut h, title);
    h.state_mut().review.invalidate();
    wait(&mut h, "Save and mark as resolved");
    write(&mut h, &title.repeat(2));
    h.get_by_label_contains("cannot be sure where");
}

#[cfg(windows)]
#[test]
fn a_locked_conflict_is_read_again_from_the_replacement_after_a_save() {
    let root = tempfile::tempdir().unwrap();
    // No conflict in the index yet. The document reader itself meets the lock.
    let repo = repository(root.path(), &[("file", b"", Some(MARKERS))]);
    let path = repo.join("file");
    assert!(unmerged(&repo).unwrap().is_empty());
    let held = fs::File::open(&path).unwrap();
    held.try_lock().unwrap();
    assert!(locked(&fs::read(&path).unwrap_err()));
    let mut held = Some(held);
    let saved = "both sides\n";
    let view = Look::with_wait(&repo, Some("file".into()), |_| {
        // Release only after the first read actually met the lock.
        drop(held.take().unwrap());
        let replacement = repo.join("replacement");
        fs::write(&replacement, saved).unwrap();
        fs::rename(replacement, &path).unwrap();
        let sides = [b'1', b'2', b'3'].map(|side| (side, "new side\n"));
        set_sides(&repo, "file", &sides);
    })
    .unwrap();
    assert!(held.is_none());
    assert_eq!(view.now["file"].code, "UU");
    assert_eq!(view.now, unmerged(&repo).unwrap());
    let shown = view.shown.unwrap();
    assert_eq!(shown.conflict.as_ref(), view.now.get("file"));
    assert_eq!(shown.text.as_deref().unwrap(), saved);
    assert_eq!(shown.stamp.unwrap().0, saved.len() as u64);
    assert!(shown.rule.is_some() && !shown.marked);
    assert_eq!(&*view.document.unwrap().text, saved);
}

#[cfg(windows)]
#[test]
fn a_lock_that_stays_hides_the_conflict_actions_after_a_bounded_wait() {
    for (stages, choice) in [
        (&b"123"[..], Resolution::MarkResolved),
        (b"12", Resolution::KeepDeletion),
        (b"13", Resolution::KeepDeletion),
        (b"1", Resolution::KeepDeletion),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().join("state"));
        let text = b"already edited\n";
        let repo = repository(root.path(), &[("file", stages, Some(text))]);
        let before = unmerged(&repo).unwrap();
        let held = fs::File::open(repo.join("file")).unwrap();
        held.try_lock().unwrap();
        let mut delays = vec![];
        let view = Look::with_wait(&repo, None, |delay| delays.push(delay)).unwrap();
        assert_eq!(delays, [10, 20, 40, 80].map(Duration::from_millis));
        assert!(view.document.is_none());
        let shown = view.shown.unwrap();
        assert!(shown.locked && shown.marked && shown.text.is_err());
        assert!(shown.choices().next().is_none());
        assert_eq!(
            run(&store, &repo, &shown, choice).unwrap_err().to_string(),
            CHANGED
        );
        drop(held);
        assert_eq!(fs::read(repo.join("file")).unwrap(), text);
        let current = Look::take(&repo, None).unwrap();
        assert_eq!(current.now, before);
        assert!(current.document.is_some());
    }
}

#[test]
fn nothing_is_said_of_conflicts_in_a_file_that_cannot_be_read_any_more() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("file", b"123", Some(MARKERS))]);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    let edited = format!("{}more\n", String::from_utf8_lossy(MARKERS));
    write(&mut h, &edited);
    fs::write(repo.join("file"), b"\0\xff").unwrap();
    h.state_mut().review.invalidate();
    wait(
        &mut h,
        "This file changed on disk while you have unsaved edits",
    );
    for label in ["No conflict markers are left", "Save and mark as resolved"] {
        assert!(h.query_by_label_contains(label).is_none(), "{label}");
    }
    assert_eq!(text(&h, "file"), edited);
}

#[test]
fn the_conflicts_of_another_merge_begin_at_its_first_file() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path(), &[("one", b"123", Some(MARKERS))]);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    h.get_by_label("Save and mark as resolved").click();
    wait(&mut h, "All conflicts resolved");
    fs::write(repo.join("two"), MARKERS).unwrap();
    let sides = [b'1', b'2', b'3'].map(|side| (side, "a side\n"));
    set_sides(&repo, "two", &sides);
    let selected = |h: &Harness<'_, Desktop>| h.state().conflict_reviews[&repo].selected.clone();
    h.state_mut().open_conflicts(&repo);
    wait(&mut h, "Conflict 1 of 1");
    assert_eq!(selected(&h).as_deref(), Some("two"));
    assert!(h.query_by_label("one  ·  Both modified").is_none());
    // With edits the page stays.
    fs::write(repo.join("a third"), MARKERS).unwrap();
    set_sides(&repo, "a third", &sides);
    h.get_by_label("Accept Incoming").click();
    wait(&mut h, "Save and mark as resolved");
    h.state_mut().open_conflicts(&repo);
    wait(&mut h, "a third  ·  Both modified");
    assert_eq!(selected(&h).as_deref(), Some("two"));
    assert_eq!(text(&h, "two"), "theirs\n");
}
