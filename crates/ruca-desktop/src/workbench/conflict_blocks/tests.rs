use super::super::folding::FLAT;
use super::*;
use crate::{
    Desktop,
    conflicts::{
        FOUND,
        tests::{repository, rests, text, wait, window},
    },
    shortcuts::Command,
    tabs::Tab,
};
use egui::{Event, Key, Modifiers};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::index::conflict::unmerged;
use std::fs;

type Window = Harness<'static, Desktop>;

const MARKERS: &str = "<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";

/// `count` lines that begin with `word`.
fn lines(word: &str, count: usize) -> String {
    (1..=count).map(|at| format!("{word} {at}\n")).collect()
}

fn blocks(h: &Window) -> &Blocks {
    let workspace = h.state().workspace.as_ref().unwrap();
    let review = &h.state().conflict_reviews[workspace];
    review.blocks.as_ref().unwrap()
}

/// The field that has the text of a file in the review.
fn source(h: &Window, file: &str) -> Id {
    let workspace = h.state().workspace.as_ref().unwrap();
    conflicts::editor_id(workspace, Path::new(file)).with("source")
}

/// Types at the start of a file's text in the review.
fn edit(h: &mut Window, file: &str, typed: &str) {
    let source = source(h, file);
    let mut state = egui::TextEdit::load_state(&h.ctx, source).unwrap();
    state.cursor.set_char_range(Some(Default::default()));
    state.store(&h.ctx, source);
    h.ctx.memory_mut(|m| m.request_focus(source));
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(typed.into()));
    h.run_steps(3);
}

fn close(h: &mut Window, tab: &Tab) {
    let workspace = h.state().workspace.clone().unwrap();
    let index = h.state().benches[&workspace].index_of(&tab.key()).unwrap();
    h.state_mut().close_or_ask(&workspace, index);
    h.run_steps(4);
}

fn has(h: &Window, tab: &Tab) -> bool {
    let workspace = h.state().workspace.as_ref().unwrap();
    h.state().benches[workspace].index_of(&tab.key()).is_some()
}

fn open(h: &Window) -> Vec<String> {
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    let names = documents.iter().map(|doc| doc.path.display().to_string());
    names.collect()
}

#[test]
fn a_conflict_stands_in_its_file_and_the_stretches_around_it_open() {
    let root = tempfile::tempdir().unwrap();
    let whole = lines("before", 60) + MARKERS + &lines("after", 60);
    let files = &[("file", &b"123"[..], Some(whole.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    for label in ["Current: a", "Incoming: b", "Accept Both"] {
        h.get_by_label(label);
    }
    // Three lines stay on either side, as in a diff.
    assert_eq!(blocks(&h).folds.stretches(), [[0, 57], [68, 125]]);
    let (band, name) = (
        "Show unchanged region, 57 hidden lines · 1–57",
        "Conflict 1 of 1",
    );
    let before = h.get_by_label(name).rect().top();
    let above = "Show more above, 57 hidden lines · 1–57";
    h.get_by_label(above).click();
    h.run_steps(4);
    assert_eq!(blocks(&h).folds.stretches(), [[20, 57], [68, 125]]);
    assert!(h.get_by_label(name).rect().top() > before + 200.);
    assert!(h.query_by_label(band).is_none());
    h.get_by_label("Show unchanged region, 37 hidden lines · 21–57")
        .click();
    h.run_steps(4);
    assert_eq!(blocks(&h).folds.stretches(), [[68, 125]]);
    // A line asked for comes with some around it, and the text was never touched.
    let ctx = h.ctx.clone();
    h.state().go_to_line(&ctx, ":100");
    h.run_steps(4);
    assert_eq!(blocks(&h).folds.stretches(), [[68, 79], [120, 125]]);
    assert_eq!(text(&h, "file"), whole);
    assert_eq!(fs::read_to_string(repo.join("file")).unwrap(), whole);
    rests(&mut h);
    // Accepting a side folds nothing anew.
    h.get_by_label("Next conflict").click();
    h.run_steps(8);
    h.get_by_label("Accept Current").click();
    wait(&mut h, "No conflict markers are left");
    assert_eq!(blocks(&h).folds.stretches(), [[64, 75], [116, 121]]);
}

#[test]
fn the_buttons_of_a_conflict_stay_in_a_narrow_pane_and_keep_their_names() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    for width in [1100., 800., 600.] {
        h.set_size(egui::vec2(width, 700.));
        let review = h.state_mut().conflict_reviews.get_mut(&repo).unwrap();
        let sides = ["main", "feature/tax-rates-by-country"].map(|name| Some(name.to_owned()));
        review.blocks.as_mut().unwrap().sides = sides;
        h.run_steps(4);
        for label in [
            "Accept Current: main",
            "Accept Incoming: feature/tax-rates-by-country",
            "Accept Both",
        ] {
            let rect = h.get_by_label(label).rect();
            assert!(rect.right() < width, "{label} at {width}: {rect:?}");
        }
    }
}

#[test]
fn what_is_accepted_can_be_undone_and_is_saved_in_the_form_the_file_has() {
    let two = format!("eins\n{MARKERS}zwei\n{MARKERS}ende").replace('\n', "\r\n");
    for utf16 in [false, true] {
        let form = |text: &str| -> Vec<u8> {
            let text = format!("\u{feff}{text}");
            if utf16 {
                text.encode_utf16().flat_map(u16::to_le_bytes).collect()
            } else {
                text.into_bytes()
            }
        };
        let root = tempfile::tempdir().unwrap();
        let bytes = form(&two);
        let files = &[("file", &b"123"[..], Some(&bytes[..]))];
        let repo = repository(root.path(), files);
        let mut h = window(root.path(), &repo);
        wait(&mut h, "Conflict 2 of 2");
        let shown = text(&h, "file").to_owned();
        h.get_all_by_label("Accept Current").next().unwrap().click();
        wait(&mut h, "Conflict 1 of 1");
        assert_eq!(text(&h, "file").matches("mine").count(), 2);
        assert_eq!(text(&h, "file").matches("theirs").count(), 1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        wait(&mut h, "Conflict 2 of 2");
        assert_eq!(text(&h, "file"), shown);
        for take in ["Accept Incoming", "Accept Both"] {
            h.get_all_by_label(take).next().unwrap().click();
            h.run_steps(4);
        }
        // By hand, too.
        edit(&mut h, "file", "!");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert_eq!(fs::read(repo.join("file")).unwrap(), bytes);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(3);
        let saved = "eins\r\ntheirs\r\nzwei\r\nmine\r\ntheirs\r\nende";
        assert_eq!(fs::read(repo.join("file")).unwrap(), form(saved));
        // Saving alone settles nothing in Git.
        wait(&mut h, "Mark resolved");
        assert_eq!(unmerged(&repo).unwrap().len(), 1);
    }
}

#[test]
fn a_file_open_in_a_tab_and_in_the_review_is_one_text() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    let tab = Tab::File("file".into());
    // The review alone has it, and no tab comes from that.
    assert!(!has(&h, &tab) && open(&h) == ["file"]);
    edit(&mut h, "file", "one ");
    h.get_by_label("Open file").click();
    h.run_steps(4);
    assert!(has(&h, &tab) && open(&h) == ["file"]);
    assert!(text(&h, "file").starts_with("one "));
    // Side by side both show it.
    let workspace = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&workspace).unwrap();
    let index = tabs.index_of(&tab.key()).unwrap();
    tabs.move_to_group(index, true, false, false);
    h.run_steps(4);
    let own = h.state().benches[&workspace].editor_id(&workspace, Path::new("file"));
    let own = own.with("source");
    h.ctx.memory_mut(|m| m.request_focus(own));
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("two ".into()));
    h.run_steps(3);
    assert!(text(&h, "file").contains("two "));
    let fields = [own, source(&h, "file")];
    assert!(
        fields
            .iter()
            .all(|field| h.ctx.read_response(*field).is_some())
    );
    // Its own tab keeps the edits, so the review closes without a question.
    close(&mut h, &Tab::Conflicts);
    assert!(!has(&h, &Tab::Conflicts) && has(&h, &tab));
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert!(text(&h, "file").contains("two "));
    // The other way round the review goes on with the file on disk.
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().open_conflicts(&workspace);
    wait(&mut h, "Open file");
    close(&mut h, &tab);
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert!(!has(&h, &tab));
    wait(&mut h, "Conflict 1 of 1");
    assert_eq!(text(&h, "file"), MARKERS);
}

#[test]
fn closing_the_review_asks_about_each_file_that_only_it_has() {
    let root = tempfile::tempdir().unwrap();
    let files = ["one", "three", "two"].map(|name| (name, &b"123"[..], Some(MARKERS.as_bytes())));
    let repo = repository(root.path(), &files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    edit(&mut h, "one", "first ");
    for (name, others) in [("three", 2), ("two", 2)] {
        h.get_by_label(&format!("{name}  ·  Both modified")).click();
        let workspace = h.state().workspace.clone().unwrap();
        for _ in 0..12_000 {
            h.run_steps(1);
            let review = &h.state().conflict_reviews[&workspace];
            if review.file() == Some(Path::new(name)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(3);
        // One that was only looked at is let go of.
        assert_eq!(open(&h).len(), others, "{name}: {:?}", open(&h));
    }
    h.get_by_label("one  ·  Both modified  ·  Unsaved");
    let tab = h.get_by_label("Conflicts").accesskit_node().description();
    assert_eq!(tab.as_deref(), Some("Unsaved changes"));
    edit(&mut h, "two", "second ");
    close(&mut h, &Tab::Conflicts);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(has(&h, &Tab::Conflicts) && text(&h, "one").starts_with("first "));
    close(&mut h, &Tab::Conflicts);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "one");
    // The dialog lies over the page, whose Save has the same name.
    h.get_all_by_label("Save").last().unwrap().click();
    h.run_steps(4);
    // Its page is under the dialog.
    let two = h.query_all_by_role_and_label(egui::accesskit::Role::Label, "two");
    assert_eq!(two.count(), 2);
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert!(!has(&h, &Tab::Conflicts) && open(&h).is_empty());
    let read = |name: &str| fs::read_to_string(repo.join(name)).unwrap();
    assert_eq!(read("one"), format!("first {MARKERS}"));
    assert_eq!([read("two"), read("three")], [MARKERS, MARKERS]);
}

#[test]
fn a_file_written_meanwhile_is_neither_overwritten_nor_marked() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    let theirs = "written by another program\n";
    fs::write(repo.join("file"), theirs).unwrap();
    h.get_by_label("Save and mark as resolved").click();
    wait(
        &mut h,
        "This file changed on disk while you have unsaved edits",
    );
    assert_eq!(fs::read_to_string(repo.join("file")).unwrap(), theirs);
    assert_eq!(text(&h, "file"), "mine\n");
    assert_eq!(unmerged(&repo).unwrap().len(), 1);
    h.get_by_label("Reload from Disk").click();
    wait(&mut h, "Mark resolved");
    assert_eq!(text(&h, "file"), theirs);
    // Reading the file again by hand looks at its conflict again, too.
    fs::write(repo.join("file"), MARKERS).unwrap();
    h.get_by_label("Reload").click();
    wait(&mut h, "Conflict 1 of 1");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.query_by_label("Mark resolved").is_some() {
        assert!(std::time::Instant::now() < until, "it can still be marked");
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn only_the_text_that_was_saved_for_it_is_marked_as_resolved() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    h.get_by_label("Save and mark as resolved").click();
    let saved = |repo: &Path| fs::read_to_string(repo.join("file")).unwrap() == "mine\n";
    while !saved(&repo) {
        h.run_steps(1);
    }
    // Typed before Git was asked.
    let documents = &mut h.state_mut().explorer.as_mut().unwrap().documents;
    documents[0].text.push_str("later\n");
    for _ in 0..200 {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(unmerged(&repo).unwrap().len(), 1);
    h.get_by_label("Save and mark as resolved").click();
    wait(&mut h, "All conflicts resolved");
    assert!(unmerged(&repo).unwrap().is_empty());
    let done = fs::read_to_string(repo.join("file")).unwrap();
    assert_eq!(done, "mine\nlater\n");
}

#[test]
fn what_another_program_writes_after_the_save_is_not_marked_as_resolved() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    h.get_by_label("Save and mark as resolved").click();
    let read = || fs::read_to_string(repo.join("file")).unwrap();
    while read() != "mine\n" {
        h.run_steps(1);
    }
    // Before Git was asked.
    fs::write(repo.join("file"), "an agent's\n").unwrap();
    wait(&mut h, "saved, but not marked as resolved");
    assert_eq!(unmerged(&repo).unwrap().len(), 1);
    // It can be marked once it was seen.
    assert_eq!(text(&h, "file"), "an agent's\n");
    h.get_by_label("Mark resolved").click();
    wait(&mut h, "All conflicts resolved");
}

#[test]
fn a_file_that_could_not_be_marked_says_so_on_its_own_page() {
    let root = tempfile::tempdir().unwrap();
    let files = ["one", "two"].map(|name| (name, &b"123"[..], Some(MARKERS.as_bytes())));
    let repo = repository(root.path(), &files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    h.get_by_label("Save and mark as resolved").click();
    h.run_steps(1);
    h.get_by_label("two  ·  Both modified").click_accesskit();
    wait(&mut h, "Another Git command is changing");
    for _ in 0..200 {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.get_by_label_contains("Another Git command is changing");
    let file = |h: &Window| h.state().conflict_reviews[&repo].file().map(Path::to_owned);
    assert_eq!(file(&h).as_deref(), Some(Path::new("one")));
    fs::remove_file(&lock).unwrap();
    h.get_by_label("Mark resolved").click();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while unmerged(&repo).unwrap().len() > 1 {
        assert!(std::time::Instant::now() < until, "it is not marked");
        h.run_steps(1);
    }
}

#[test]
fn a_button_of_the_review_in_the_group_beside_works_at_the_first_press() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Open file").click();
    h.run_steps(4);
    let tabs = h.state_mut().benches.get_mut(&repo).unwrap();
    let index = tabs.index_of(&Tab::File("file".into()).key()).unwrap();
    tabs.move_to_group(index, true, false, false);
    h.run_steps(4);
    let own = h.state().benches[&repo].editor_id(&repo, Path::new("file"));
    let own = own.with("source");
    let type_there = |h: &mut Window, event: Event| {
        let tabs = h.state_mut().benches.get_mut(&repo).unwrap();
        tabs.focus(tabs.index_of(&Tab::File("file".into()).key()).unwrap());
        h.run_steps(2);
        h.ctx.memory_mut(|m| m.request_focus(own));
        h.run_steps(1);
        h.input_mut().events.push(event);
        h.run_steps(3);
    };
    type_there(&mut h, Event::Text("typed".into()));
    let typed = text(&h, "file").to_owned();
    assert!(typed.contains("typed"));
    let pos = h.get_by_label("Accept Current").rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(3);
    let accepted = typed.replace(MARKERS, "mine\n");
    assert_ne!(accepted, typed);
    assert_eq!(text(&h, "file"), accepted);
    // The tab takes that back, too, and does it again.
    let key = |modifiers| Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    type_there(&mut h, key(Modifiers::COMMAND));
    assert_ne!(text(&h, "file"), accepted);
    type_there(&mut h, key(Modifiers::COMMAND | Modifiers::SHIFT));
    assert_eq!(text(&h, "file"), accepted);
}

#[test]
fn a_draft_that_was_given_up_in_the_tab_does_not_come_back_in_the_review() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    edit(&mut h, "file", "draft ");
    h.get_by_label("Open file").click();
    h.run_steps(4);
    fs::write(repo.join("file"), "theirs\n").unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().read_again(&ctx);
    wait(
        &mut h,
        "This file changed on disk while you have unsaved edits",
    );
    h.get_by_label("Reload from Disk").click();
    h.run_steps(4);
    assert_eq!(text(&h, "file"), "theirs\n");
    h.state_mut().open_conflicts(&repo);
    wait(&mut h, "Mark resolved");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(text(&h, "file"), "theirs\n");
}

#[test]
fn going_on_to_another_file_waits_until_the_one_that_was_saved_is_marked() {
    let root = tempfile::tempdir().unwrap();
    let files = &[
        ("one", &b"123"[..], Some(MARKERS.as_bytes())),
        ("two", b"123", Some(b"without markers\n")),
    ];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    h.get_by_label("Save and mark as resolved").click();
    h.run_steps(1);
    h.get_by_label("two  ·  Both modified").click_accesskit();
    h.run_steps(1);
    // Nor does the page say anything of what it did not look at.
    assert!(h.query_by_label_contains("cannot be sure where").is_none());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.state().conflict_reviews[&repo].file() != Some(Path::new("two")) {
        assert!(std::time::Instant::now() < until, "the page stays");
        h.run_steps(1);
    }
    let left = unmerged(&repo).unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), ["two"]);
    assert_eq!(fs::read_to_string(repo.join("one")).unwrap(), "mine\n");
}

#[test]
fn what_is_settled_saves_itself_with_the_setting_for_it() {
    let root = tempfile::tempdir().unwrap();
    let two = format!("{MARKERS}between\n{MARKERS}");
    let files = &[("file", &b"123"[..], Some(two.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    h.state_mut().settings.autosave = true;
    h.state_mut().settings.autosave_delay_ms = 200;
    let saved = |h: &mut Window, text: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match fs::read_to_string(repo.join("file")) {
                Ok(actual) if actual == text => break,
                Err(error) if !conflicts::locked(&error) => panic!("{error}"),
                result => assert!(std::time::Instant::now() < until, "{result:?}"),
            }
            h.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // The save can be visible on disk before the new review has arrived.
        crate::job::calm::settle(h);
    };
    wait(&mut h, "Conflict 2 of 2");
    h.get_all_by_label("Accept Current").next().unwrap().click();
    // Half of it is no reason to mark anything, and it can still be undone.
    saved(&mut h, &format!("mine\nbetween\n{MARKERS}"));
    wait(&mut h, "Conflict 1 of 1");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    saved(&mut h, &two);
    for left in ["Conflict 2 of 2", "Conflict 1 of 1"] {
        wait(&mut h, left);
        h.get_all_by_label("Accept Incoming")
            .next()
            .unwrap()
            .click();
        h.run_steps(4);
    }
    saved(&mut h, "theirs\nbetween\ntheirs\n");
    wait(&mut h, "Mark resolved");
    assert_eq!(unmerged(&repo).unwrap().len(), 1);
}

#[test]
fn leaving_the_workspace_asks_for_edits_that_only_the_review_has() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    edit(&mut h, "file", "mine: ");
    h.state_mut().next = Some(crate::Navigation::Workspace(repo.clone()));
    h.run_steps(4);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    // The question brought it to the front, in a tab of its own.
    assert!(has(&h, &Tab::File("file".into())) && has(&h, &Tab::Conflicts));
    assert_eq!(text(&h, "file"), format!("mine: {MARKERS}"));
    assert_eq!(open(&h), ["file"]);
}

#[test]
fn a_file_renamed_in_the_tree_leaves_the_review_with_its_edits() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    h.get_by_label("Accept Current").click();
    wait(&mut h, "Save and mark as resolved");
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.rename(Path::new("file"), "other").unwrap();
    h.state_mut().review.invalidate();
    wait(&mut h, "This file is not in the workspace");
    assert!(has(&h, &Tab::File("other".into())));
    assert_eq!(text(&h, "other"), "mine\n");
    assert!(h.query_by_label("Save and mark as resolved").is_none());
}

#[test]
fn search_and_the_other_commands_of_the_editor_are_for_the_review_s_text() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("note.md", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    // Its own tab would show it rendered.
    h.state_mut().previews.insert("note.md".into());
    wait(&mut h, "Conflict 1 of 1");
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("theirs".into()));
    h.run_steps(6);
    let found = ["1 found", "1 of 1"].map(|label| h.query_by_label(label).is_some());
    assert!(found.contains(&true));
    let wrap = h.state().settings.word_wrap;
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::ToggleWordWrap);
    assert_ne!(h.state().settings.word_wrap, wrap);
}

#[test]
fn markers_broken_by_hand_are_left_to_the_hand() {
    let root = tempfile::tempdir().unwrap();
    let files = &[("file", &b"123"[..], Some(MARKERS.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, "Conflict 1 of 1");
    // The first marker is no marker any more, and the last one belongs to nothing.
    edit(&mut h, "file", "x");
    wait(&mut h, "cannot be sure where");
    for label in ["Accept Current", "Save and mark as resolved"] {
        assert!(h.query_by_label(label).is_none(), "{label}");
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h, "Accept Current");
    assert!(h.query_by_label_contains("cannot be sure where").is_none());
}

#[test]
fn a_file_of_many_conflicts_costs_what_is_in_view() {
    let root = tempfile::tempdir().unwrap();
    let count = 1500;
    let whole = (lines("line", 14) + MARKERS).repeat(count);
    let files = &[("file", &b"123"[..], Some(whole.as_bytes()))];
    let repo = repository(root.path(), files);
    let mut h = window(root.path(), &repo);
    wait(&mut h, &format!("Conflict 1 of {count}"));
    let counted = |h: &mut Window, act: &dyn Fn(&mut Window)| {
        h.run_steps(3);
        FOUND.set(0);
        DRAWN.set(0);
        FLAT.set(0);
        act(h);
        h.run_steps(4);
        assert!(DRAWN.get() < 60, "{} were drawn", DRAWN.get());
        [FOUND.get(), FLAT.get()]
    };
    // Frames alone look for nothing.
    assert_eq!(counted(&mut h, &|h| h.run_steps(1)), [0, 0]);
    // An edit reads the text once, and the rows that stay folded are not made again.
    let once = |h: &mut Window| h.get_all_by_label("Accept Both").next().unwrap().click();
    assert_eq!(counted(&mut h, &once), [1, 0]);
    h.get_by_label(&format!("Conflict 1 of {}", count - 1));
    let source = source(&h, "file");
    let typed = |h: &mut Window| {
        h.ctx.memory_mut(|m| m.request_focus(source));
        h.run_steps(1);
        h.input_mut().events.push(Event::Text("x".into()));
    };
    assert_eq!(counted(&mut h, &typed), [1, 0]);
    // The last one is a press away.
    h.get_by_label("Previous conflict").click();
    h.run_steps(8);
    let last = count - 1;
    h.get_by_label(&format!("Conflict {last} of {last}"));
}
