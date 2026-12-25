//! The tidy-up in the real Settings page, with a script in the agent's place.
#![cfg(unix)]
use super::*;
use crate::{
    Page,
    bots::{
        memory::tests::{click, open},
        tests::{Window, setup},
    },
};
use egui_kittest::kittest::Queryable;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

/// A window whose only agent is a script. It keeps its arguments, prompt and process IDs, and
/// answers with `answer` once that is there. Its child outlives a script that is killed alone.
pub(in crate::bots::memory) fn window(root: &Path) -> io::Result<(Window, Uuid)> {
    let (mut h, _, _, one, _) = setup(root)?;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let script = bin.join("claude");
    let dir = root.display();
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{dir}/args'\ncat >'{dir}/prompt'\n\
             sleep 300 &\necho $$ $! >'{dir}/pids.new'\nmv '{dir}/pids.new' '{dir}/pids'\n\
             while [ ! -e '{dir}/answer' ]; do sleep 0.05; done\nkill $!\ncat '{dir}/answer'\n"
        ),
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.agents = crate::offered(&app.installed_agents, &app.agent_preferences);
    assert_eq!(app.commit_agent().expect("the script").program, script);
    let chats = h.state().sessions.chats()?;
    for text in [
        "Ship on Fridays",
        "Friday is ship day",
        "Old office",
        "Tabs",
    ] {
        chats.edit_memory(one, None, Some(text), None)?;
    }
    open(&mut h, one);
    Ok((h, one))
}

#[track_caller]
pub(in crate::bots::memory) fn until(h: &mut Window, done: impl Fn(&Window) -> bool) {
    // macOS can take over 20 seconds to check a new script before its first run.
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done(h) {
        assert!(Instant::now() < deadline, "the window never got there");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

fn facts(h: &Window, bot: Uuid) -> Vec<(String, String)> {
    let facts = h
        .state()
        .sessions
        .chats()
        .unwrap()
        .memory_facts(bot, None, 100);
    let facts = facts.unwrap().into_iter();
    facts.map(|fact| (fact.text, fact.id)).collect()
}

pub(in crate::bots::memory) fn texts(h: &Window, bot: Uuid) -> Vec<String> {
    let mut texts: Vec<_> = facts(h, bot).into_iter().map(|(text, _)| text).collect();
    texts.sort();
    texts
}

/// An answer that merges, rewords and drops.
pub(in crate::bots::memory) fn answer(h: &Window, bot: Uuid) -> String {
    let facts = facts(h, bot);
    let id = |text: &str| &facts.iter().find(|(said, _)| said == text).unwrap().1;
    format!(
        "```json\n{{\"changes\":[{{\"kind\":\"merge\",\"facts\":[\"{}\",\"{}\"],\"text\":\"Ship every Friday\"}},\
         {{\"kind\":\"reword\",\"fact\":\"{}\",\"text\":\"Indent with tabs\"}},\
         {{\"kind\":\"drop\",\"fact\":\"{}\"}}]}}\n```\n",
        id("Ship on Fridays"),
        id("Friday is ship day"),
        id("Tabs"),
        id("Old office"),
    )
}

fn tick(h: &mut Window, label: &str) {
    h.get_by_label(label).click_accesskit();
    h.run_steps(3);
}

pub(in crate::bots::memory) const BEFORE: [&str; 4] = [
    "Friday is ship day",
    "Old office",
    "Ship on Fridays",
    "Tabs",
];

#[test]
fn only_the_ticked_lines_are_saved_and_history_undoes_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    until(&mut h, |h| {
        h.query_by_label_contains("uses its tokens").is_some()
    });
    // Showing the memory starts nothing.
    assert!(!root.path().join("args").exists());
    fs::write(root.path().join("answer"), answer(&h, bot))?;
    click(&mut h, "Tidy up");
    until(&mut h, |h| h.query_by_label("Proposed changes").is_some());
    let args = fs::read_to_string(root.path().join("args"))?;
    assert!(args.contains("--tools\n\n--permission-mode\ndontAsk"));
    let prompt = fs::read_to_string(root.path().join("prompt"))?;
    assert!(prompt.contains("\"text\":\"Old office\""));
    assert_eq!(texts(&h, bot), BEFORE);
    h.get_by_label("Before: Friday is ship day");

    tick(&mut h, "Merge 2 facts: Ship every Friday");
    tick(&mut h, "Forget: Old office");
    click(&mut h, "Save ticked changes");
    until(&mut h, |h| {
        h.query_by_label("Saved 2 changes. Undo them in History.")
            .is_some()
    });
    assert_eq!(texts(&h, bot), ["Ship every Friday", "Tabs"]);
    let chats = h.state().sessions.chats()?;
    for entry in &chats.memory_history(bot, None, 3)? {
        chats.undo_memory(bot, entry.seq)?;
    }
    assert_eq!(texts(&h, bot), BEFORE);
    Ok(())
}

#[test]
fn codex_tidies_up_outside_the_bot_s_repository() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, bot) = window(root.path())?;
    let (program, dir) = (root.path().join("bin/codex"), root.path().display());
    fs::write(
        &program,
        format!(
            "#!/bin/sh\ncase \"$*\" in *'mcp list --json') echo '[]' ;;\n\
             *) cat >/dev/null; ls -A >'{dir}/files'; pwd -P >'{dir}/ran' ;; esac\n"
        ),
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
    let agent = CommitAgent {
        id: "codex",
        program,
        model: None,
        command: None,
        runs: Default::default(),
    };
    let store = &h.state().sessions;
    // It answered nothing, so there is nothing to propose.
    assert!(propose(store, bot, &agent, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read_to_string(root.path().join("files"))?, "");
    let ran = fs::read_to_string(root.path().join("ran"))?;
    let cwd = store.chats()?.bot(bot)?.cwd.canonicalize()?;
    assert!(!Path::new(ran.trim()).starts_with(cwd));
    Ok(())
}

#[test]
fn a_proposal_for_facts_that_changed_is_not_saved() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    fs::write(root.path().join("answer"), answer(&h, bot))?;
    click(&mut h, "Tidy up");
    until(&mut h, |h| h.query_by_label("Proposed changes").is_some());
    let chats = h.state().sessions.chats()?;
    chats.edit_memory(bot, None, Some("New"), None)?;
    let before = texts(&h, bot);
    tick(&mut h, "Forget: Old office");
    click(&mut h, "Save ticked changes");
    until(&mut h, |h| h.query_by_label("Start again").is_some());
    h.get_by_label_contains("facts changed after the tidy-up read them");
    assert_eq!(texts(&h, bot), before);

    // An answer that can't be used says so and changes nothing.
    let hidden = answer(&h, bot).replace("Indent with", "Indent\u{E0041} with");
    fs::write(root.path().join("answer"), hidden)?;
    click(&mut h, "Start again");
    until(&mut h, |h| {
        h.query_by_label_contains("It writes hidden characters")
            .is_some()
    });
    assert_eq!(texts(&h, bot), before);
    Ok(())
}

#[test]
fn a_run_ends_with_its_processes_when_canceled_left_or_at_exit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    let pids = root.path().join("pids");
    let alive = |pid: &str| {
        // SAFETY: signal 0 only asks whether the process exists.
        unsafe { libc::kill(pid.parse().unwrap(), 0) == 0 }
    };
    let ways: [fn(&mut Window); 5] = [
        |h| click(h, "Cancel tidy-up"),
        |h| click(h, "Hide memory"),
        |h| h.state_mut().page = Page::Workbench,
        |h| eframe::App::on_exit(h.state_mut(), None),
        // The agent of a canceled run can still be ending when the app exits.
        |h| {
            h.get_by_label("Cancel tidy-up").click_accesskit();
            h.run_steps(2);
            h.get_by_label_contains("Tidy-up canceled");
            eframe::App::on_exit(h.state_mut(), None);
        },
    ];
    for (way, end) in ways.into_iter().enumerate() {
        if way == 2 {
            open(&mut h, bot);
        }
        if way == 3 {
            h.state_mut().page = Page::Settings;
            h.run_steps(3);
        }
        // No agent starts once the app has said that it exits.
        h.state_mut().agent_runs = Default::default();
        h.run_steps(1);
        click(&mut h, "Tidy up");
        until(&mut h, |_| pids.exists());
        let started = fs::read_to_string(&pids)?;
        fs::remove_file(&pids)?;
        assert_eq!(
            started.split_whitespace().filter(|pid| alive(pid)).count(),
            2
        );
        end(&mut h);
        if way >= 3 {
            // Nothing runs after this callback, so the script is gone when it returns.
            assert!(!alive(started.split_whitespace().next().unwrap()));
        }
        until(&mut h, |_| !started.split_whitespace().any(alive));
        assert_eq!(texts(&h, bot), BEFORE);
    }
    Ok(())
}
