//! The form over a real repository, with a script in the agent's place.
#![cfg(unix)]
use super::*;
use crate::pulls::Pulls;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

const GENERATE: &str = "Generate title and description";
const TEMPLATE: &str = "## What\n\n- [ ] Tested\n";

fn git(path: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {said}");
}

fn commit(path: &Path, files: &[(&str, &str)], message: &str) {
    for (name, text) in files {
        let file = path.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", message]);
}

/// A branch `feature` that counts to two, over a `main` with these files.
fn repository(path: &Path, files: &[(&str, &str)]) {
    fs::create_dir(path).unwrap();
    git(path, &["init", "-q", "-b", "main"]);
    commit(path, &[("file", "one\n")], "init");
    if !files.is_empty() {
        commit(path, files, "Add templates");
    }
    git(path, &["switch", "-qc", "feature"]);
    commit(path, &[("file", "two\n")], "Count to two");
}

/// A script that keeps its arguments, prompt and process IDs, and answers with the file
/// `answer` once that is there. Its child outlives a script that is killed alone.
fn stand_in(dir: &Path) -> CommitAgent {
    let program = dir.join("claude");
    let to = dir.display();
    // macOS's shell tells of the killed child as soon as it is gone, as if that were the reason.
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{to}/args'\ncat >'{to}/prompt'\n\
         sleep 300 &\necho $$ $! >'{to}/pids.new'\nmv '{to}/pids.new' '{to}/pids'\n\
         while [ ! -e '{to}/answer' ]; do sleep 0.05; done\n\
         {{ kill $!; wait $!; }} 2>/dev/null\n\
         cat '{to}/answer'\nrm '{to}/answer'\n[ ! -e '{to}/fail' ]\n"
    );
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    CommitAgent {
        id: "claude",
        program,
        model: None,
        command: None,
        runs: Default::default(),
    }
}

struct Forms {
    list: Vec<Pulls>,
    shown: usize,
}

struct Window {
    ui: Harness<'static, Forms>,
    runs: Arc<review::Runs>,
    root: tempfile::TempDir,
}

impl Window {
    /// The form over a repository with these files on `main`, and one more repository's.
    fn new(files: &[(&str, &str)]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let agent = stand_in(root.path());
        let runs = agent.runs.clone();
        let list = ["one", "two"].map(|name| {
            let repo = root.path().join(name);
            repository(&repo, files);
            Pulls::unloaded_tasks(&repo)
        });
        let ui = Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(
                |ui, forms: &mut Forms| {
                    forms.list[forms.shown].show(ui, false, None);
                },
                Forms {
                    list: list.into(),
                    shown: 0,
                },
            );
        let writing = Writing {
            agent: Some(agent),
            ..Default::default()
        };
        writing.lend(&ui.ctx);
        let mut window = Self { ui, runs, root };
        for shown in [1, 0] {
            window.ui.state_mut().shown = shown;
            window.ui.run_steps(2);
            window.press("New pull request");
            window.wait("Open as a draft");
        }
        window
    }

    #[track_caller]
    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        // macOS can take over 20 seconds to check a new script before its first run.
        let deadline = Instant::now() + Duration::from_secs(90);
        while !done(self) {
            assert!(Instant::now() < deadline, "the form never got there");
            self.ui.run_steps(1);
            std::thread::sleep(Duration::from_millis(10));
        }
        self.ui.run_steps(2);
    }

    #[track_caller]
    fn wait(&mut self, label: &str) {
        self.until(|w| w.ui.query_by_label_contains(label).is_some());
    }

    fn press(&mut self, label: &str) {
        self.ui.get_by_label(label).click_accesskit();
        self.ui.run_steps(3);
    }

    fn write(&mut self, field: &str, text: &str) {
        let field = self
            .ui
            .get_by_role_and_label(egui::accesskit::Role::TextInput, field);
        field.focus();
        field.type_text(text);
        self.ui.run_steps(2);
    }

    fn text(&self) -> (String, String) {
        use egui::accesskit::Role;
        let value = |role, label| self.ui.get_by_role_and_label(role, label).value().unwrap();
        (
            value(Role::TextInput, "Title"),
            value(Role::MultilineTextInput, "Description"),
        )
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// Presses Generate and gives the process IDs of the script and its child.
    fn generate(&mut self) -> Vec<i32> {
        let _ = fs::remove_file(self.file("pids"));
        self.press(GENERATE);
        self.until(|w| w.file("pids").exists());
        let pids = fs::read_to_string(self.file("pids")).unwrap();
        pids.split_whitespace()
            .map(|id| id.parse().unwrap())
            .collect()
    }

    fn answer(&mut self, text: &str) {
        fs::write(self.file("answer.new"), text).unwrap();
        fs::rename(self.file("answer.new"), self.file("answer")).unwrap();
        self.until(|w| {
            let forms = w.ui.state();
            let draft = forms.list[forms.shown].draft.as_ref().unwrap();
            !draft.writer.running()
        });
    }
}

fn alive(pid: &i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(*pid, 0) == 0 }
}

#[test]
fn the_agent_fills_the_form_and_every_text_it_replaced_comes_back() {
    let mut w = Window::new(&[(".github/pull_request_template.md", TEMPLATE)]);
    assert_eq!(w.text(), ("Count to two".into(), TEMPLATE.into()));
    w.write("Title", " by hand");
    let typed = ("Count to two by hand".to_owned(), TEMPLATE.to_owned());
    w.generate();
    // Nothing can be typed or sent meanwhile.
    w.write("Title", " and more");
    w.write("Into branch", "x");
    assert_eq!(w.text(), typed);
    for label in ["Create pull request", GENERATE] {
        assert!(
            w.ui.get_by_label(label).accesskit_node().is_disabled(),
            "{label}"
        );
    }
    let args = fs::read_to_string(w.file("args")).unwrap();
    assert!(
        args.contains("--tools\n\n--permission-mode\ndontAsk"),
        "{args}"
    );
    let prompt = fs::read_to_string(w.file("prompt")).unwrap();
    for part in [
        "Head branch: feature\nCurrent base: main\nCurrent title: Count to two by hand\n",
        "Retain every heading",
        "- [ ] Tested",
        "Commits:\n- Count to two\n",
        "Changed files:\nM\tfile\n",
        "+two\n",
    ] {
        assert!(prompt.contains(part), "{part:?} is not in {prompt}");
    }
    w.answer(
        "It is {done}:\n```json\n{\"title\":\"Count \\u200bfurther.\",\"body\":\"## What\\n\\nTwo {2}.\\n\"}\n```\nBye.",
    );
    w.ui.get_by_label_contains("Written by claude. Read it through");
    assert_eq!(
        w.text(),
        ("Count further".into(), "## What\n\nTwo {2}.".into())
    );
    assert!(
        !w.ui
            .get_by_label("Create pull request")
            .accesskit_node()
            .is_disabled()
    );

    // A second draft does not cost the first text, and none of them a description.
    w.write("Title", "!");
    w.generate();
    w.answer(r#"{"title":"Third"}"#);
    assert_eq!(w.text(), ("Third".into(), "## What\n\nTwo {2}.".into()));
    let steps = [
        ("Undo", "Count further!"),
        ("Undo", "Count to two by hand"),
        ("Redo", "Count further!"),
        ("Undo", "Count to two by hand"),
    ];
    for (label, title) in steps {
        w.press(label);
        assert_eq!(w.text().0, title);
    }
    assert_eq!(w.text(), typed);
    assert!(w.ui.query_by_label("Undo").is_none());
    // Neither does one made after going back.
    w.generate();
    w.answer(r#"{"title":"Fourth","body":"4"}"#);
    for title in ["Count to two by hand", "Count further!", "Third"] {
        w.press("Undo");
        assert_eq!(w.text().0, title);
    }
}

#[test]
fn a_run_ends_with_its_processes_when_stopped_closed_or_at_exit() {
    let mut w = Window::new(&[]);
    let before = w.text();
    assert_eq!(before, ("Count to two".into(), String::new()));
    let ways: [fn(&mut Window); 4] = [
        |w| w.press("Stop writing"),
        |w| w.press("Cancel"),
        |w| w.ui.state_mut().list[0] = Pulls::unloaded_tasks(&w.file("one")),
        |w| w.runs.finish(),
    ];
    for (at, end) in ways.into_iter().enumerate() {
        if at > 1 {
            w.press("New pull request");
            w.wait("Open as a draft");
        }
        let pids = w.generate();
        assert!(pids.len() == 2 && pids.iter().all(alive));
        w.ui.get_by_label("claude is writing…");
        end(&mut w);
        let deadline = Instant::now() + Duration::from_secs(20);
        while pids.iter().any(alive) {
            assert!(Instant::now() < deadline, "way {at} left {pids:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        if at % 3 == 0 {
            w.until(|w| w.ui.query_by_label("Stop writing").is_none());
            assert_eq!(w.text(), before);
        }
        w.ui.run_steps(2);
    }
    // The app is about to exit, so no other agent starts.
    fs::remove_file(w.file("pids")).unwrap();
    w.press(GENERATE);
    w.until(|w| w.ui.query_by_label("Stop writing").is_none());
    assert!(!w.file("pids").exists());
    let prompt = fs::read_to_string(w.file("prompt")).unwrap();
    assert!(prompt.contains("start with `## Problem`"));
    assert!(prompt.contains("Current description: (empty)"));
}

#[test]
fn a_draft_waits_for_its_own_form() {
    let mut w = Window::new(&[]);
    w.generate();
    w.ui.state_mut().shown = 1;
    w.ui.run_steps(2);
    fs::write(w.file("answer"), r#"{"title":"For one","body":"1"}"#).unwrap();
    w.until(|w| !w.file("answer").exists());
    for _ in 0..20 {
        w.ui.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(w.text(), ("Count to two".into(), String::new()));
    w.ui.state_mut().shown = 0;
    w.wait("Written by claude");
    assert_eq!(w.text(), ("For one".into(), "1".into()));
}

#[test]
fn a_failure_keeps_the_text_and_says_what_to_do() {
    let mut w = Window::new(&[]);
    let before = w.text();
    for (answer, said) in [
        ("I can't do that.", "claude did not answer with a title"),
        (
            r#"{"title":" ","body":"x"}"#,
            "claude did not answer with a title",
        ),
        (r#"{"body":"x"}"#, "claude did not answer with a title"),
    ] {
        w.generate();
        w.answer(answer);
        w.ui.get_by_label_contains(said);
        assert_eq!(w.text(), before);
    }
    fs::write(w.file("fail"), "").unwrap();
    w.generate();
    w.answer("Not logged in · Please run /login\n");
    w.ui.get_by_label(
        "claude could not write the title and description: Not logged in · Please run /login",
    );
    assert_eq!(w.text(), before);
    // Nothing is started for a base that is not there, is the branch itself, or has it all.
    fs::remove_file(w.file("pids")).unwrap();
    w.write("Into branch", "-gone");
    w.press(GENERATE);
    w.wait("There is no branch main-gone on this computer");
    let mut base = |name: &str| {
        w.ui.state_mut().list[0].draft.as_mut().unwrap().base = name.into();
        w.ui.run_steps(2);
        w.ui.get_by_label(GENERATE).accesskit_node().is_disabled()
    };
    assert!(base(" ") && base("feature") && !base("main"));
    git(&w.file("one"), &["branch", "same"]);
    w.ui.state_mut().list[0].draft.as_mut().unwrap().base = "same".into();
    w.ui.run_steps(2);
    w.press(GENERATE);
    w.wait("no commits that same does not have");
    assert!(!w.file("pids").exists());
}

#[test]
fn a_change_too_long_to_send_whole_is_said() {
    let mut w = Window::new(&[]);
    let long = "line\n".repeat(80_000);
    commit(&w.file("one"), &[("long", &long)], "Add much");
    w.generate();
    let prompt = fs::read_to_string(w.file("prompt")).unwrap();
    assert!(prompt.len() < 300 * 1024 && prompt.contains("The patch was too long and ends early."));
    assert!(prompt.contains("- Add much\n- Count to two\n"));
    assert!(prompt.ends_with("No prose or code fences."));
    w.answer(r#"{"title":"Much","body":"More"}"#);
    w.ui.get_by_label_contains("too long to send whole");
}

#[test]
fn several_templates_are_a_choice_that_can_be_undone() {
    let mut w = Window::new(&[
        ("docs/PULL_REQUEST_TEMPLATE/bug.md", "## Bug\n"),
        ("docs/PULL_REQUEST_TEMPLATE/feature.md", "## Feature\n"),
    ]);
    assert_eq!(w.text().1, "");
    w.press("Template");
    w.press("docs/PULL_REQUEST_TEMPLATE/feature.md");
    assert_eq!(w.text(), ("Count to two".into(), "## Feature\n".into()));
    w.press("Undo");
    assert_eq!(w.text().1, "");
}

#[test]
fn the_keyboard_goes_on_to_stop_and_back_and_a_held_key_starts_one_agent() {
    let mut w = Window::new(&[]);
    let focused = |w: &Window, label: &str| w.ui.get_by_label(label).accesskit_node().is_focused();
    let enter = |w: &mut Window, pressed: bool| {
        w.ui.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            // egui tells a repeat by the key not having been let go.
            repeat: false,
            modifiers: Default::default(),
        });
        w.ui.run_steps(3);
    };
    w.ui.get_by_label(GENERATE).focus();
    w.ui.run_steps(2);
    for _ in 0..3 {
        enter(&mut w, true);
        assert!(focused(&w, "Stop writing"));
    }
    enter(&mut w, false);
    enter(&mut w, true);
    assert!(w.ui.query_by_label("Stop writing").is_none());
    assert!(focused(&w, GENERATE));
}

#[test]
fn the_window_lends_its_agent_and_defaults_and_ends_the_runs_at_exit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let agent = stand_in(root.path());
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(root.path().as_os_str());
    app.agents = crate::offered(&app.installed_agents, &app.agent_preferences);
    (app.settings.pull_as_draft, app.settings.open_created_pull) = (true, true);
    h.run_steps(2);
    let writing = Writing::of(&h.ctx);
    let lent = writing.agent.unwrap();
    assert_eq!(lent.program, agent.program);
    assert!(writing.as_draft && writing.open);
    let repo = root.path().join("offered");
    repository(&repo, &[]);
    let request = Request {
        agent: lent,
        path: repo,
        remote: "origin",
        base: "main".into(),
        head: "feature".into(),
        commit: None,
        title: String::new(),
        body: String::new(),
    };
    let _run = Run::start(&h.ctx, request);
    let pids = root.path().join("pids");
    let deadline = Instant::now() + Duration::from_secs(90);
    while !pids.exists() {
        assert!(Instant::now() < deadline, "the script never ran");
        std::thread::sleep(Duration::from_millis(10));
    }
    eframe::App::on_exit(h.state_mut(), None);
    // A killed process is still there until the system has cleared it away.
    for pid in fs::read_to_string(pids)?.split_whitespace() {
        let pid = pid.parse().unwrap();
        while alive(&pid) {
            assert!(Instant::now() < deadline, "{pid} goes on");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}
