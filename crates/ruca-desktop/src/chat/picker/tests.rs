//! The lists in a real message box, over a small repository. No agent is started.
use super::*;
use egui::{
    ImeEvent, Modifiers, TextEdit, accesskit,
    text::{CCursor, CCursorRange},
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

type Window<'a> = Harness<'a, Chat>;

/// Behind the name of each skill of the repository.
const TOLD: &str = "Skill · Made for a test";

const FILES: [&str; 5] = [
    "docs/main/notes.md",
    "src/domain.rs",
    "src/main.rs",
    "src/chat/room.rs",
    "문서/회의록.md",
];

/// Puts `text` in the box as if it had been typed, with the cursor behind it.
pub(in crate::chat) fn write(h: &mut Window<'_>, text: &str) {
    write_at(h, text, text.chars().count());
}

fn write_at(h: &mut Window<'_>, text: &str, cursor: usize) {
    h.state_mut().prompt = text.to_owned();
    place(h, cursor, cursor);
}

fn place(h: &mut Window<'_>, from: usize, to: usize) {
    let field = h.state().composer_input.unwrap();
    let mut state = TextEdit::load_state(&h.ctx, field).unwrap_or_default();
    let range = CCursorRange::two(CCursor::new(from), CCursor::new(to));
    state.cursor.set_char_range(Some(range));
    state.store(&h.ctx, field);
    h.run_steps(3);
}

/// The characters before the cursor, when nothing is selected.
pub(in crate::chat) fn cursor(h: &Window<'_>) -> usize {
    let field = h.state().composer_input.unwrap();
    let state = TextEdit::load_state(&h.ctx, field).unwrap();
    let range = state.cursor.char_range().unwrap();
    assert!(range.is_empty(), "{range:?}");
    range.primary.index
}

pub(in crate::chat) fn writing(h: &Window<'_>) -> bool {
    let field = h.state().composer_input;
    field.is_some() && h.ctx.memory(|m| m.focused()) == field
}

fn send(h: &mut Window<'_>, events: impl IntoIterator<Item = Event>) {
    h.input_mut().events.extend(events);
    h.run_steps(3);
}

fn text(text: &str) -> Event {
    Event::Text(text.into())
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn press(h: &mut Window<'_>, pressed: Key) {
    send(h, [key(pressed)]);
}

#[track_caller]
fn wait(h: &mut Window<'_>, ready: impl Fn(&Window<'_>) -> bool) {
    let until = Instant::now() + Duration::from_secs(90);
    while !ready(h) {
        assert!(Instant::now() < until, "timed out");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The rows of the list that hold `part`, from the top, without what is only said of one.
fn rows(h: &Window<'_>, part: &str) -> Vec<String> {
    let mut rows: Vec<_> = h
        .query_all_by_label_contains(part)
        .filter(|node| node.accesskit_node().live() == accesskit::Live::Off)
        .map(|node| (node.rect().top(), node.accesskit_node().label()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().filter_map(|(_, label)| label).collect()
}

/// A new chat with `agent` in a repository of [`FILES`] and two skills.
fn window(root: &Path, agent: Provider) -> io::Result<Window<'static>> {
    let work = root.join("work");
    for file in FILES {
        let file = work.join(file);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, "")?;
    }
    for skill in ["zz-release", "zz-plan-release"] {
        let folder = work.join(".claude/skills").join(skill);
        fs::create_dir_all(&folder)?;
        let head = format!("---\nname: {skill}\ndescription: Made for a test\n---\n");
        fs::write(folder.join("SKILL.md"), head)?;
    }
    let git = std::process::Command::new("git")
        .arg("-C")
        .arg(&work)
        .args(["init", "-q"])
        .status()?;
    assert!(git.success());
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(&work, agent)?;
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![agent]);
    chat.focus_composer = true;
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 760.))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &work, &mut width, None),
            chat,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    assert!(writing(&h));
    Ok(h)
}

/// The text of the word that ends `before`, with its sign.
fn word(before: &str) -> Option<&str> {
    Word::at(before, true).map(|word| &before[word.start..])
}

#[test]
fn the_word_at_the_cursor_opens_a_list() {
    for (before, found) in [
        ("@", Some("@")),
        ("look at @src/ma", Some("@src/ma")),
        ("look at\n@", Some("@")),
        // An address is no mention, but scripts without spaces have one behind any letter.
        ("mail me@home", None),
        ("me@home @x", Some("@x")),
        ("문서@회의", Some("@회의")),
        ("资料（@a", Some("@a")),
        ("(@a", None),
        ("@src/main.rs ", None),
        ("a@b@c", None),
        // A command stands at the start, a skill also within a message.
        ("/", Some("/")),
        ("/pd", Some("/pd")),
        ("/pdf read this", None),
        ("look /pd", Some("/pd")),
        ("look\n/", Some("/")),
        ("and/or", None),
        ("see /usr/bin", None),
        ("see /skill:a/b", Some("/skill:a/b")),
        (" /new", Some("/new")),
        ("", None),
    ] {
        assert_eq!(word(before), found, "{before:?}");
    }
    assert_eq!(Word::at("look /pd", false), None);
    assert!(Word::at("look @pd", false).is_some());
    // What is that long is no name, and is not looked for in every frame.
    assert_eq!(word(&format!("@{}", "a".repeat(LONGEST + 1))), None);
}

#[test]
fn a_member_of_a_room_can_have_spaces_in_the_name() {
    let names = ["ivy bot", "sage", "sage two", "everyone"].map(str::to_owned);
    for (before, found) in [
        ("Hi @iv", Some("@iv")),
        ("Hi @Ivy B", Some("@Ivy B")),
        // By its second word, and until the name is complete.
        ("Hi @bot", Some("@bot")),
        ("Hi @Ivy Bot ", None),
        ("Hi @sage t", None),
        ("Hi @ivy\nbot", None),
        ("Hi @nobody is here", None),
        ("/x", None),
        ("mail me@ivy b", None),
    ] {
        let word = Word::member(before, &names).map(|word| &before[word.start..]);
        assert_eq!(word, found, "{before:?}");
    }
    let order = |query| names.each_ref().map(|name| member_rank(name, query));
    assert_eq!(order("sage"), [None, Some(0), Some(1), None]);
    assert_eq!(order("bot"), [Some(2), None, None, None]);
}

#[test]
fn a_file_or_folder_takes_the_place_of_the_word_at_the_cursor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write_at(&mut h, "Compare @main with the rest", 13);
    wait(&mut h, |h| h.query_by_label("src/main.rs").is_some());
    let found = [
        "src/main.rs",
        "docs/main/",
        "src/domain.rs",
        "docs/main/notes.md",
    ];
    assert_eq!(rows(&h, "main"), found);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "Compare @src/main.rs with the rest");
    assert_eq!(cursor(&h), "Compare @src/main.rs ".chars().count());
    assert!(writing(&h));
    assert_eq!(rows(&h, "main"), ["Remove File mention src/main.rs"]);

    // One Undo has the message as it was, and typing goes on at the word.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().composer(), "Compare @main with the rest");
    assert_eq!(cursor(&h), 13);

    // Tab chooses too and stays in the box, here a folder further down.
    wait(&mut h, |h| h.query_by_label("docs/main/").is_some());
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Tab);
    assert_eq!(h.state().composer(), "Compare @docs/main/ with the rest");
    assert!(writing(&h));

    // Behind a letter of a script without spaces it gets one, and a click is as good.
    write_at(&mut h, "이것@회의를 봐", 5);
    wait(&mut h, |h| h.query_by_label("문서/회의록.md").is_some());
    h.get_by_label("문서/회의록.md").click();
    h.run_steps(3);
    assert_eq!(h.state().composer(), "이것 @문서/회의록.md 를 봐");
    assert!(writing(&h));
    Ok(())
}

#[test]
fn escape_closes_the_list_for_that_word_and_a_selection_opens_none() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "See @ma");
    wait(&mut h, |h| h.query_by_label("src/main.rs").is_some());
    press(&mut h, Key::Escape);
    assert!(writing(&h));
    assert!(rows(&h, "main").is_empty());
    send(&mut h, [text("i")]);
    assert_eq!(h.state().composer(), "See @mai");
    assert!(rows(&h, "main").is_empty());
    // The next word has a list again.
    send(&mut h, [text(" @ma")]);
    wait(&mut h, |h| h.query_by_label("src/main.rs").is_some());
    let end = h.state().composer().chars().count();
    place(&mut h, 0, end);
    assert!(rows(&h, "main").is_empty());
    Ok(())
}

#[test]
fn escape_stops_a_running_turn_only_while_no_list_is_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"));
    // One of the past without an agent would count as interrupted.
    let turn = "INSERT INTO turns(chat,session,prompt,state,created)
                VALUES(?,?,'Go','running',4102444800000)";
    let ids = [h.state().current.unwrap(), Uuid::new_v4()].map(|id| id.to_string());
    db.and_then(|db| db.execute(turn, ids)).unwrap();
    wait(&mut h, |h| !h.state().turns.is_empty());
    for text in ["/", "See @ma", "/no-such-thing"] {
        write(&mut h, text);
        press(&mut h, Key::Escape);
        assert!(h.state().stopping.is_none() && writing(&h), "{text}");
    }
    press(&mut h, Key::Escape);
    assert!(h.state().stopping.is_some());
    Ok(())
}

#[test]
fn a_word_that_no_file_answers_says_that_not_all_files_were_searched() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    for (text, row) in [("```\n@zzz-none", false), ("Look at @domain", true)] {
        write(&mut h, text);
        crate::job::calm::settle(&mut h);
        assert_eq!(h.query_by_label("src/domain.rs").is_some(), row);
        assert!(h.query_by_label(NAMES_CUT).is_none());
        h.state_mut().picker.files.partial = true;
        h.run_steps(2);
        h.get_by_label(NAMES_CUT);
        if row {
            press(&mut h, Key::Escape);
            assert!(h.query_by_label(NAMES_CUT).is_none());
        } else {
            // Without a row Enter goes on in the code, and does not send it.
            press(&mut h, Key::Enter);
            assert_eq!(h.state().prompt, "```\n@zzz-none\n");
        }
        assert!(writing(&h));
    }
    Ok(())
}

#[test]
fn tab_leaves_the_box_backwards_and_from_a_list_without_a_row() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    let field = h.state().composer_input.unwrap();
    write(&mut h, "See @ma");
    wait(&mut h, |h| h.query_by_label("src/main.rs").is_some());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(!writing(&h));
    assert_eq!(h.state().composer(), "See @ma");
    h.ctx.memory_mut(|m| m.request_focus(field));
    write(&mut h, "/no-such-thing");
    wait(&mut h, |h| {
        h.query_by_label("No matching commands or skills").is_some()
    });
    assert!(writing(&h));
    press(&mut h, Key::Tab);
    assert!(!writing(&h));
    assert_eq!(h.state().composer(), "/no-such-thing");
    Ok(())
}

#[test]
fn a_key_right_behind_a_letter_is_for_the_finished_word() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "See @");
    wait(&mut h, |h| h.query_by_label("src/main.rs").is_some());
    // All of it in one frame, as after a hitch.
    send(&mut h, [text("chat/ro"), key(Key::Enter), text("too")]);
    assert_eq!(h.state().composer(), "See @src/chat/room.rs too");
    assert!(h.state().pending.is_none());
    // The list of a word begun in that frame is not there yet: the key waits for it as well.
    h.state_mut().prompt.clear();
    h.run_steps(2);
    send(&mut h, [text("@domain"), key(Key::Enter)]);
    h.run_steps(3);
    assert!(h.state().pending.is_none());
    if h.state().composer() == "@domain" {
        wait(&mut h, |h| h.query_by_label("src/domain.rs").is_some());
        press(&mut h, Key::Enter);
    }
    assert_eq!(h.state().composer(), "@src/domain.rs ");
    Ok(())
}

#[test]
fn a_word_is_composed_without_losing_a_syllable_to_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    let preedit = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
    write_at(&mut h, "봐  줘", 2);
    send(&mut h, [text("@")]);
    send(&mut h, [Event::Ime(ImeEvent::Enabled), preedit("회")]);
    assert_eq!(h.state().composer(), "봐 @회 줘");
    wait(&mut h, |h| h.query_by_label("문서/회의록.md").is_some());
    // The keys belong to the input method.
    for pressed in [Key::Enter, Key::Tab, Key::ArrowDown] {
        send(&mut h, [preedit("회"), key(pressed)]);
        assert_eq!(h.state().composer(), "봐 @회 줘", "{pressed:?}");
    }
    let end = Event::Ime(ImeEvent::Commit("회".into()));
    send(&mut h, [end, Event::Ime(ImeEvent::Disabled)]);
    assert_eq!(h.state().composer(), "봐 @회 줘");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "봐 @문서/회의록.md 줘");
    assert!(h.state().pending.is_none());

    // Korean on a Mac, where Enter first ends the syllable.
    use crate::input_method_tests::{Mac, korean};
    let mut mac = Mac::new(&h.ctx);
    write(&mut h, "봐 @");
    mac.types(&mut h, &korean("회의\n"), 1);
    assert_eq!(h.state().composer(), "봐 @회의");
    wait(&mut h, |h| h.query_by_label("문서/회의록.md").is_some());
    mac.types(&mut h, &korean("\n가."), 1);
    assert_eq!(h.state().composer(), "봐 @문서/회의록.md 가.");
    // The end of a syllable is not the end of the word: a closed list stays closed.
    write(&mut h, "봐 @");
    wait(&mut h, |h| !rows(h, "회의록").is_empty());
    press(&mut h, Key::Escape);
    mac.types(&mut h, &korean("회의"), 1);
    assert_eq!(h.state().composer(), "봐 @회의");
    assert!(rows(&h, "회의록").is_empty());
    Ok(())
}

#[test]
fn the_best_command_or_skill_is_marked_and_the_rest_of_the_message_stays() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "/zz-rel");
    wait(&mut h, |h| rows(h, "zz-").len() == 2);
    let found = ["release", "plan-release"].map(|name| format!("/zz-{name} {TOLD}"));
    assert_eq!(rows(&h, "zz-"), found);
    // Also from within the name, which goes with it.
    write_at(&mut h, "/zz-release now", 6);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/zz-release now");
    assert_eq!(h.state().commands.skill.as_deref(), Some("zz-release"));
    assert_eq!(cursor(&h), "/zz-release ".len());

    // Within a message there are skills only.
    write_at(&mut h, "Then do /release please", 16);
    assert_eq!(rows(&h, "zz-").len(), 2);
    assert!(rows(&h, "/review ").is_empty());
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "Then do /zz-release please");

    // A command is found by its name before its description, and is not run into the text that
    // stands behind it. Tab never runs one.
    write(&mut h, "/effort");
    let found = rows(&h, "/");
    assert_eq!(found[0], "/effort Choose reasoning effort");
    assert_eq!(found[1], "/model Choose the model and reasoning effort");
    write_at(&mut h, "/perm fix this", 5);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/permissions fix this");
    assert!(h.query_by_label("Accept edits").is_none());
    write(&mut h, "/perm");
    press(&mut h, Key::Tab);
    assert_eq!(h.state().composer(), "/permissions ");
    assert!(writing(&h) && h.query_by_label("Accept edits").is_none());
    write(&mut h, "/perm");
    press(&mut h, Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().composer(), "");
    h.get_by_label("Accept edits");
    Ok(())
}

#[test]
fn a_command_runs_with_enter_and_a_context_is_not_cleared_for_a_similar_word() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    // A click writes the command out, as Tab does.
    write(&mut h, "/perm");
    let row = rows(&h, "/permissions ").remove(0);
    h.get_by_label(&row).click();
    h.run_steps(3);
    assert_eq!(h.state().composer(), "/permissions ");
    assert!(writing(&h) && h.query_by_label("Accept edits").is_none());

    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"));
    let context = "UPDATE chats SET thread='a context'";
    db.and_then(|db| db.execute(context, [])).unwrap();
    write(&mut h, "/car");
    wait(&mut h, |h| rows(h, "/clear ").len() == 1);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/clear ");
    assert!(h.state().error.is_none());
    // Its own name does run it, which this chat without a turn refuses.
    write(&mut h, "/cle");
    press(&mut h, Key::Enter);
    assert!(h.state().error.is_some());
    Ok(())
}

#[test]
fn a_screen_reader_is_told_of_the_marked_row() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    let said = |h: &Window<'_>| {
        let mut nodes = h.root().children_recursive();
        let live = nodes.find(|node| node.accesskit_node().live() != accesskit::Live::Off);
        live.and_then(|node| node.accesskit_node().value())
    };
    write(&mut h, "/zz-");
    wait(&mut h, |h| rows(h, "zz-").len() == 2);
    h.run_steps(4);
    let row = |name: &str, at: u8| Some(format!("/zz-{name} {TOLD}, {at} of 2"));
    assert_eq!(said(&h), row("plan-release", 1));
    h.key_press(Key::ArrowDown);
    h.step();
    assert_eq!(said(&h), None, "only once the keys have paused");
    h.run_steps(4);
    assert_eq!(said(&h), row("release", 2));
    write(&mut h, "/no-such-thing");
    assert_eq!(said(&h).as_deref(), Some("No matching commands or skills"));
    Ok(())
}

/// A file of the repository the window works in.
fn put(root: &Path, path: &str, text: &str) -> io::Result<()> {
    let path = root.join("work").join(path);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, text)
}

#[test]
fn gemini_is_offered_nothing_it_would_read_as_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Gemini)?;
    put(root.path(), ".claude/commands/zz-mine.md", "Mine")?;
    write(&mut h, "/zz-");
    wait(&mut h, |h| {
        h.query_by_label("No matching commands or skills").is_some()
    });
    write(&mut h, "Do /zz-");
    assert!(rows(&h, "zz-").is_empty());
    Ok(())
}

#[test]
fn the_user_s_claude_commands_are_there_as_soon_as_the_list_opens_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "/zz-");
    wait(&mut h, |h| rows(h, "zz-").len() == 2);
    let long = "Deploys the application. ".repeat(20);
    let head = format!("---\ndescription: {long}\nargument-hint: <stage>\n---\n");
    put(root.path(), ".claude/commands/zz-ops/deploy.md", &head)?;
    put(root.path(), ".claude/commands/review.md", "Our review")?;
    put(root.path(), ".claude/commands/plan.md", "Our plan")?;
    write(&mut h, "");
    write(&mut h, "/zz-ops:de");
    wait(&mut h, |h| rows(h, "/zz-ops:deploy").len() == 1);
    let row = rows(&h, "/zz-ops:deploy").remove(0);
    assert!(row.starts_with("/zz-ops:deploy <stage> Command · Deploys the"));
    // On one line, however long it is.
    assert!(h.get_by_label(&row).rect().height() < 30.);
    // It is only written out, for its argument, and is the agent's.
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/zz-ops:deploy ");
    assert!(writing(&h) && h.state().pending.is_none() && h.state().error.is_none());

    // Claude runs this one instead of its own, and anyone can have put it there.
    write(&mut h, "/review");
    let ours = "/review Command in .claude/commands/review.md · Our review";
    assert_eq!(rows(&h, "/review "), [ours]);
    // Ruca's is another one, so it is told which is which.
    write(&mut h, "/plan");
    let ours = "/plan Command in .claude/commands/plan.md · Our plan";
    assert_eq!(rows(&h, "/plan "), ["/plan Switch to Plan mode", ours]);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/plan ");
    assert_eq!(h.state().commands.skill.as_deref(), Some("plan"));
    // Found by what it does, too, but behind other words a command is none.
    write(&mut h, "/application");
    assert_eq!(rows(&h, "/zz-ops:deploy").len(), 1);
    write(&mut h, "See /application");
    assert!(rows(&h, "zz-").is_empty());
    write(&mut h, "See /zz-ops");
    assert!(rows(&h, "zz-").is_empty());
    Ok(())
}

#[test]
fn what_is_written_is_what_the_agent_understands() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let words = ("Use the zz-pack skill ", "Then the zz-pack skill go");
    for (agent, (first, inner)) in [
        (Provider::Codex, ("$zz-pack ", "Then $zz-pack go")),
        (Provider::Copilot, ("/zz-pack ", "Then /zz-pack go")),
        (Provider::OpenCode, words),
        (Provider::Gemini, words),
    ] {
        let root = root.path().join(format!("{agent:?}"));
        put(
            &root,
            ".agents/skills/zz-pack/SKILL.md",
            "---\nname: zz-pack\ndescription: Packs\n---\n",
        )?;
        let mut h = window(&root, agent)?;
        write(&mut h, "/zz-pa");
        wait(&mut h, |h| rows(h, "zz-pack Skill · Packs").len() == 1);
        press(&mut h, Key::Enter);
        assert_eq!(h.state().composer(), first);
        assert_eq!(cursor(&h), first.len());
        assert!(h.state().pending.is_none());
        write_at(&mut h, "Then /zz-pack go", 9);
        wait(&mut h, |h| rows(h, "zz-pack Skill").len() == 1);
        press(&mut h, Key::Tab);
        assert_eq!(h.state().composer(), inner);
    }
    Ok(())
}

#[test]
fn a_hangul_name_is_found_as_typed_and_written_as_claude_knows_it() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let root = tempfile::tempdir()?;
    let apart: String = "배포".nfd().collect();
    put(
        root.path(),
        &format!(".claude/commands/{apart}.md"),
        "올린다",
    )?;
    let mut h = window(root.path(), Provider::Claude)?;
    write_at(&mut h, "/배포 지금", 2);
    wait(&mut h, |h| rows(h, "올린다").len() == 1);
    press(&mut h, Key::Enter);
    let written = h.state().composer().to_owned();
    assert_eq!(written.nfc().collect::<String>(), "/배포 지금");
    let name = &written[1..written.find(' ').unwrap()];
    let file = root.path().join("work/.claude/commands");
    let names = fs::read_dir(file)?.map(|it| it.unwrap().file_name());
    assert_eq!(names.collect::<Vec<_>>(), [format!("{name}.md").as_str()]);
    Ok(())
}

#[test]
fn a_command_that_was_pasted_is_known_as_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    put(root.path(), ".claude/commands/zz-ship.md", "")?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "/zz-ship it now");
    assert!(rows(&h, "zz-").is_empty());
    let known = |h: &Window<'_>| !h.state().offered.list(Provider::Claude).is_empty();
    wait(&mut h, known);
    let offers = h.state().offered.list(Provider::Claude);
    let command = |text| super::super::reply::command(Provider::Claude, text, offers);
    assert!(command("/zz-ship it now") && !command("/zz-shipped"));
    Ok(())
}

#[test]
fn a_bot_s_own_skills_are_listed_in_its_chats_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let bot = |name: &str| {
        let role = ruca_sessions::chat::bots::Role {
            name: name.into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        chats.register_bot(&root.path().join("work"), Provider::Claude, role)
    };
    let (sage, other) = (bot("Sage")?, bot("Other")?);
    let skill = chats.bot_skills_folder(sage).join("zz-pdf");
    fs::create_dir_all(&skill)?;
    fs::write(skill.join("SKILL.md"), "---\ndescription: Reads\n---\n")?;
    let listed = |h: &mut Window<'_>| {
        h.run_steps(4);
        write(h, "");
        write(h, "/zz-");
        // Those of the repository are read in the same go.
        wait(h, |h| rows(h, "/zz-release").len() == 1);
        rows(h, "/ruca-bot:zz-pdf")
    };
    assert!(listed(&mut h).is_empty());
    for (bot, count) in [(sage, 1), (other, 0)] {
        h.state_mut().start_with_bot(bot);
        assert_eq!(listed(&mut h).len(), count);
        let home = chats.open_bot_thread(bot, "home")?;
        *h.state_mut() = Chat::of(home);
        h.state_mut().providers = Some(vec![Provider::Claude]);
        assert_eq!(listed(&mut h).len(), count);
    }
    Ok(())
}

#[test]
fn enter_waits_for_the_first_look_but_not_with_a_command_of_ruca() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Claude)?;
    write(&mut h, "/zz-");
    wait(&mut h, |h| rows(h, "zz-").len() == 2);
    write(&mut h, "");
    let ctx = h.ctx.clone();
    let gate = h.state_mut().offered.stall(&ctx, "zz-late");
    write(&mut h, "/zz-l");
    h.get_by_label("Loading commands and skills…");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/zz-l");
    assert!(h.state().pending.is_none());
    drop(gate);
    wait(&mut h, |h| rows(h, "/zz-late").len() == 1);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/zz-late ");

    // The history is no more than like it, and must not open in the place of a skill.
    let gate = h.state_mut().offered.stall(&ctx, "history");
    write(&mut h, "/history");
    assert_eq!(rows(&h, "/resume ").len(), 1);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/history");
    drop(gate);
    wait(&mut h, |h| rows(h, "/history ").len() == 1);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "/history ");
    // Unless it was gone to.
    let _gate = h.state_mut().offered.stall(&ctx, "history");
    write(&mut h, "/history");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Tab);
    assert_eq!(h.state().composer(), "/resume ");

    let _gate = h.state_mut().offered.stall(&ctx, "zz-late");
    write(&mut h, "/perm");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().composer(), "");
    Ok(())
}

#[test]
fn a_gemini_bot_skill_is_reviewed_then_inserted_without_sending() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), Provider::Gemini)?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let bot = chats.register_bot(
        &root.path().join("work"),
        Provider::Gemini,
        ruca_sessions::chat::bots::Role {
            name: "Sage".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let skill = chats.bot_skills_folder(bot).join("zz-facts");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: zz-facts\ndescription: Checks facts\n---\nCite a source.",
    )?;
    h.state_mut().start_with_bot(bot);
    h.run_steps(4);
    // Switching from a saved chat to a new bot draft changes the editor ID.
    let field = h.state().composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(field));
    let typed = "/ruca-bot:zz-facts";
    write(&mut h, typed);
    wait(&mut h, |h| !rows(h, "Review ruca-bot:zz-facts").is_empty());
    assert!(writing(&h));
    press(&mut h, Key::Enter);
    wait(&mut h, |h| {
        assert!(
            h.state().picker.review.is_some(),
            "review was closed, draft {:?}",
            h.state().composer()
        );
        if let Some(Err(error)) = &h.state().picker.review.as_ref().unwrap().body {
            panic!("review failed: {error}");
        }
        h.query_by_label("Insert into this draft").is_some()
    });
    assert_eq!(h.state().composer(), typed);
    assert!(h.state().pending.is_none());
    // The dialog changes height when the file replaces the loading indicator.
    // Activate the reviewed button by identity after that layout has settled.
    h.run_steps(3);
    h.get_by_label_contains("Cite a source.");
    let insert = h.get_by_label("Insert into this draft");
    assert!(!insert.accesskit_node().is_disabled());
    insert.click_accesskit();
    h.run_steps(4);
    assert!(h.state().picker.review.is_none());
    assert!(h.state().composer().contains("Cite a source."));
    assert!(!h.state().composer().contains(typed));
    assert!(h.state().pending.is_none());
    Ok(())
}
