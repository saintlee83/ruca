mod stack;

use super::*;
use crate::review::{PanelTarget, Review};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read as _, Write},
    net::TcpListener,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

/// Stands in for `https://api.github.com`.
pub(super) static SERVER: OnceLock<String> = OnceLock::new();
/// Only the form has this. The list has a button named like the form's title.
const FORM: &str = "Open as a draft";
const ISOLATED: &str = "RUCA_PUSH_CREATE_TEST";

/// Runs the named test again in a process with its own profile and no way to reach GitHub.
/// True inside that process.
fn isolated(name: &str) -> bool {
    offline(&format!("pulls::create::tests::{name}"))
}

/// The same for the whole name of any test.
pub(crate) fn offline(test: &str) -> bool {
    if std::env::var_os(ISOLATED).is_some() {
        return true;
    }
    let profile = tempfile::tempdir().unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .env(ISOLATED, "1")
        .env("RUCA_HOME", profile.path())
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

#[derive(Clone, Copy)]
enum OnCreate {
    /// With this status, and nothing is created.
    Refuse(u16),
    /// Creates it, then hangs up without a reply.
    LoseReply,
}

#[derive(Default)]
struct GitHub {
    next: Option<OnCreate>,
    /// Runs before the next answer about a branch, the last read before a push.
    meanwhile: Option<Box<dyn FnOnce() + Send>>,
    /// Runs before the first answer about a branch to be stacked, which is published by then.
    published: Option<Box<dyn FnOnce() + Send>>,
    /// Every request to create, and the pull requests that are open.
    sent: Vec<Value>,
    open: Vec<Value>,
    /// Every request to stack, the numbers in the stack, and the refusal of the next one.
    stacking: Vec<Value>,
    stack: Vec<u64>,
    refuse_stack: Option<(u16, Value)>,
    /// The method and target of every request.
    asked: Vec<String>,
    /// The sign-in may not see `team/app`.
    hidden: bool,
}

/// The commit of a branch of the bare repository, empty without one.
fn tip(bare: &Path, branch: &str) -> String {
    let out = Command::new("git")
        .arg("--git-dir")
        .arg(bare)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// An open pull request as `acme/app` describes it.
fn pull(bare: &Path, number: u64, title: &Value, head: &str, base: &str) -> Value {
    let repo = json!({"full_name": "acme/app", "id": 1});
    json!({
        "number": number, "title": title, "state": "open",
        "html_url": format!("https://github.com/acme/app/pull/{number}"),
        "head": {"ref": head, "sha": tip(bare, head), "repo": repo},
        "base": {"ref": base, "sha": tip(bare, base), "repo": repo},
    })
}

impl GitHub {
    fn stack_record(&self) -> Value {
        let pulls: Vec<_> = self.stack.iter().map(|n| json!({"number": n})).collect();
        json!({"number": 3, "open": true, "pull_requests": pulls})
    }
}

/// Answers for `acme/app` from the branches of the bare repository. In `team/app`, which it can
/// be a fork of, the default branch is `trunk`.
fn serve(bare: PathBuf) -> Arc<Mutex<GitHub>> {
    let state = Arc::new(Mutex::new(GitHub::default()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    SERVER.set(format!("http://{address}")).unwrap();
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let (mut first, mut line, mut length) = (String::new(), String::new(), 0);
            reader.read_line(&mut first).unwrap();
            while reader.read_line(&mut line).unwrap() > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let target = first.split(' ').nth(1).unwrap();
            let mut github = shared.lock().unwrap();
            let line = first.rsplit_once(' ').unwrap().0;
            github.asked.push(line.to_owned());
            let original = target.starts_with("/repos/team/app");
            let (status, reply) = if original && github.hidden {
                (404, json!({"message": "Not Found"}))
            } else if first.starts_with("POST") && target.contains("/stacks") {
                let asked: Value = serde_json::from_slice(&body).unwrap();
                github.stacking.push(asked.clone());
                if let Some(refusal) = github.refuse_stack.take() {
                    refusal
                } else {
                    let added = asked["pull_requests"].as_array().unwrap().iter();
                    github.stack.extend(added.filter_map(Value::as_u64));
                    (201, github.stack_record())
                }
            } else if first.starts_with("POST") {
                let asked: Value = serde_json::from_slice(&body).unwrap();
                github.sent.push(asked.clone());
                let next = github.next.take();
                if let Some(OnCreate::Refuse(status)) = next {
                    (status, json!({}))
                } else {
                    let name = |side: &str| asked[side].as_str().unwrap().to_owned();
                    let pull = pull(&bare, 7, &asked["title"], &name("head"), &name("base"));
                    github.open.push(pull.clone());
                    if next.is_some() {
                        continue;
                    }
                    (201, pull)
                }
            } else if target.contains("/pulls?") {
                let mut open = github.open.clone();
                if let Some((_, head)) = target.split_once("head=acme%3A") {
                    let head = head.split('&').next().unwrap();
                    open.retain(|pull| pull["head"]["ref"] == head);
                }
                (200, json!(open))
            } else if let Some((_, number)) = target.split_once("/stacks?pull_request=") {
                let held = github.stack.contains(&number.parse().unwrap());
                (200, json!(held.then(|| github.stack_record()).as_slice()))
            } else if let Some((_, branch)) = target.split_once("/branches/") {
                if let Some(work) = github.published.take() {
                    work();
                }
                (
                    200,
                    json!({"name": branch, "commit": {"sha": tip(&bare, branch)}}),
                )
            } else if let Some((_, branch)) = target.split_once("/git/ref/") {
                if let Some(work) = github.meanwhile.take() {
                    work();
                }
                let sha = tip(&bare, branch.trim_start_matches("heads/"));
                if sha.is_empty() {
                    (404, json!({}))
                } else {
                    let name = format!("refs/{branch}");
                    (200, json!({"ref": name, "object": {"sha": sha}}))
                }
            } else {
                let trunk = if original { "trunk" } else { "main" };
                (
                    200,
                    json!({"default_branch": trunk, "id": 1, "full_name": "acme/app"}),
                )
            };
            drop(github);
            let reply = reply.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} R\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    state
}

struct App {
    review: Review,
    store: Store,
    repo: PathBuf,
    /// The page last asked to be opened in the browser.
    page: Option<String>,
    /// The Checks panel's button in place of Source Control.
    checks: bool,
}

struct Fixture {
    window: Harness<'static, App>,
    github: Arc<Mutex<GitHub>>,
    repo: PathBuf,
    bare: PathBuf,
    _root: tempfile::TempDir,
}

impl Fixture {
    /// `feature` holds one commit that `origin` does not have.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let (repo, bare) = (root.path().join("repo"), root.path().join("bare.git"));
        std::fs::create_dir(&repo).unwrap();
        git(
            root.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("file"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "init"]);
        git(
            &repo,
            &["remote", "add", "origin", "https://github.com/acme/app.git"],
        );
        // Pushes stay on this machine, and nothing here fetches.
        git(
            &repo,
            &["config", "remote.origin.pushurl", bare.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "origin", "main"]);
        git(&repo, &["switch", "-qc", "feature"]);
        let github = serve(bare.clone());
        let app = App {
            review: Review::default(),
            store: Store::new(root.path().join("state")),
            repo: repo.clone(),
            page: None,
            checks: false,
        };
        let window = Harness::builder()
            .with_size(egui::vec2(1200.0, 900.0))
            .build_state(
                |ctx, app: &mut App| {
                    egui::SidePanel::right("source")
                        .exact_width(420.0)
                        .show(ctx, |ui| {
                            if app.checks {
                                let _ = app.review.offer_pull(ui, &app.repo);
                                return;
                            }
                            let target = PanelTarget::Direct(&app.repo);
                            app.review.panel(ui, target, &app.store, &mut false, None);
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let ask = app.review.show(ui, &app.repo, &[], false);
                        if let Some(crate::review::Ask::Browse(page)) = ask {
                            app.page = Some(page);
                        }
                    });
                },
                app,
            );
        let mut fixture = Self {
            window,
            github,
            repo,
            bare,
            _root: root,
        };
        fixture.commit("Count to two");
        fixture
    }

    /// `acme/app` is a fork of `team/app`, which is the remote `upstream`.
    fn fork() -> Self {
        let f = Self::new();
        let original = f.original();
        let original = original.to_str().unwrap();
        let address = "https://github.com/team/app";
        git(&f.repo, &["init", "-q", "--bare", original]);
        git(&f.repo, &["remote", "add", "upstream", address]);
        git(&f.repo, &["config", "remote.upstream.pushurl", original]);
        f
    }

    /// What a push to `upstream` would change.
    fn original(&self) -> PathBuf {
        self.bare.with_file_name("original.git")
    }

    /// The branch is in the fork, nothing in the original, and only `repo` got a pull request.
    fn sent_only_to(&self, repo: &str) {
        assert_eq!(self.remote_head(), self.head());
        assert_eq!(git(&self.original(), &["for-each-ref"]), "");
        let github = self.github.lock().unwrap();
        let posts = github.asked.iter().filter(|line| line.starts_with("POST"));
        let posts: Vec<_> = posts.collect();
        assert_eq!(posts, [&format!("POST /repos/{repo}/pulls")]);
    }

    fn commit(&mut self, message: &str) {
        std::fs::write(self.repo.join("file"), message).unwrap();
        git(&self.repo, &["commit", "-qam", message]);
        self.window.state_mut().review.invalidate();
    }

    fn wait(&mut self, label: &str) {
        let until = Instant::now() + LIMIT;
        while Instant::now() < until {
            self.window.run_steps(2);
            if self.window.query_by_label_contains(label).is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the window never showed {label:?}");
    }

    /// Source Control offers exactly this, its status read again.
    fn wait_offer(&mut self, label: &str) {
        let until = Instant::now() + LIMIT;
        while Instant::now() < until {
            self.window.run_steps(2);
            if self.window.query_by_label(label).is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Source Control never offered {label:?}");
    }

    /// Opens the form from Source Control and writes a title and a description.
    fn compose(&mut self, button: &str) {
        self.wait(button);
        self.window.get_by_label(button).click();
        self.wait(FORM);
        use egui::accesskit::Role;
        for (role, label, text) in [
            (Role::TextInput, "Title", " by hand"),
            (Role::MultilineTextInput, "Description", "Because."),
        ] {
            let field = self.window.get_by_role_and_label(role, label);
            field.focus();
            field.type_text(text);
            self.window.run_steps(2);
        }
    }

    /// Presses the form's button, which stands left of Source Control's.
    fn confirm(&mut self, label: &str, clicks: usize) {
        self.window.state_mut().review.pulls_changed = None;
        self.window.run_steps(2);
        let at = self
            .window
            .query_all_by_label(label)
            .map(|node| node.rect().center())
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .unwrap();
        self.window
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        for _ in 0..clicks {
            for pressed in [true, false] {
                self.window
                    .input_mut()
                    .events
                    .push(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                self.window.step();
            }
        }
    }

    fn remote_head(&self) -> String {
        git(
            &self.bare,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/heads/feature",
            ],
        )
    }

    fn head(&self) -> String {
        git(&self.repo, &["rev-parse", "HEAD"])
    }

    fn meanwhile(&self, commands: &'static [&'static [&'static str]]) {
        let repo = self.repo.clone();
        self.github.lock().unwrap().meanwhile = Some(Box::new(move || {
            for args in commands {
                git(&repo, args);
            }
        }));
    }

    fn sent(&self) -> Vec<Value> {
        self.github.lock().unwrap().sent.clone()
    }

    /// The pane went on to read the pull request that was created.
    fn wait_created(&mut self) {
        let until = Instant::now() + LIMIT;
        while Instant::now() < until {
            self.window.run_steps(2);
            if self.window.state().review.pulls_changed.is_some()
                && self.window.query_by_label(FORM).is_none()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the form never finished");
    }
}

const PUSH: &str = "Push & Create PR";
/// For real pushes on a busy machine.
const LIMIT: Duration = Duration::from_secs(90);

#[test]
fn an_unpublished_branch_is_pushed_and_created_once_on_a_double_click() {
    if !isolated("an_unpublished_branch_is_pushed_and_created_once_on_a_double_click") {
        return;
    }
    let mut f = Fixture::new();
    std::fs::write(f.repo.join("loose"), "not committed").unwrap();
    f.compose(PUSH);
    f.window
        .get_by_label_contains("Uncommitted changes are not included.");
    assert_eq!(crate::focus::tests::nameless(&f.window), [""; 0]);
    f.confirm(PUSH, 2);
    f.wait_created();
    assert_eq!(f.remote_head(), f.head());
    let sent = f.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0],
        json!({"head": "feature", "base": "main", "title": "Count to two by hand",
               "body": "Because.", "draft": false})
    );
}

#[test]
fn a_forks_branch_goes_to_upstream_which_the_form_names_and_is_never_pushed_there() {
    if !isolated("a_forks_branch_goes_to_upstream_which_the_form_names_and_is_never_pushed_there") {
        return;
    }
    let mut f = Fixture::fork();
    f.compose(PUSH);
    for text in [
        "Pushes feature to origin (acme/app), then creates a pull request in team/app.",
        "#12 here is an issue or pull request of team/app.",
    ] {
        f.window.get_by_label(text);
    }
    let on = |f: &Fixture, label: &str| {
        let radio = f.window.get_by_label(label).accesskit_node();
        radio.toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(on(&f, "team/app (upstream)") && !on(&f, "acme/app (origin)"));
    assert_eq!(crate::focus::tests::nameless(&f.window), [""; 0]);
    f.confirm("Push & Create PR in team/app", 2);
    f.wait_created();
    f.sent_only_to("team/app");
    assert_eq!(
        f.sent(),
        [
            json!({"head": "acme:feature", "base": "trunk", "title": "Count to two by hand",
               "body": "Because.", "draft": false})
        ]
    );
    // No stack is offered to a fork's branch, so nothing is asked for one.
    let github = f.github.lock().unwrap();
    let lists = github.asked.iter().filter(|line| line.contains("/pulls?"));
    assert!(
        lists
            .into_iter()
            .all(|line| line.contains("head=acme%3Afeature"))
    );
}

#[test]
fn the_form_can_go_to_the_fork_instead_and_keeps_its_texts() {
    if !isolated("the_form_can_go_to_the_fork_instead_and_keeps_its_texts") {
        return;
    }
    let mut f = Fixture::fork();
    f.compose(PUSH);
    f.window.get_by_label("acme/app (origin)").focus();
    f.window.run_steps(2);
    f.window.key_press(egui::Key::Space);
    f.wait("Pushes feature to origin, then creates a pull request in acme/app.");
    f.window.run_steps(2);
    // The keyboard is where it was.
    assert!(f.window.get_by_label("acme/app (origin)").is_focused());
    assert!(f.window.query_by_label_contains("#12 here").is_none());
    f.confirm("Push & Create PR in acme/app", 1);
    f.wait_created();
    f.sent_only_to("acme/app");
    assert_eq!(
        f.sent(),
        [
            json!({"head": "feature", "base": "main", "title": "Count to two by hand",
               "body": "Because.", "draft": false})
        ]
    );
}

#[test]
fn an_upstream_gone_before_confirming_gets_nothing_and_neither_does_the_fork() {
    if !isolated("an_upstream_gone_before_confirming_gets_nothing_and_neither_does_the_fork") {
        return;
    }
    let mut f = Fixture::fork();
    f.compose(PUSH);
    git(&f.repo, &["remote", "remove", "upstream"]);
    f.confirm("Push & Create PR in team/app", 1);
    f.wait("team/app is not upstream of this project now. Nothing was sent.");
    assert!(f.sent().is_empty() && f.remote_head().is_empty());
    // Now the form names the only one that is left.
    f.window
        .get_by_label("Pushes feature to origin, then creates a pull request in acme/app.");
    f.confirm(PUSH, 1);
    f.wait_created();
    f.sent_only_to("acme/app");
    assert_eq!(f.sent()[0]["base"], "main");
}

#[test]
fn another_fork_as_origin_is_named_among_the_choices_before_it_gets_anything() {
    if !isolated("another_fork_as_origin_is_named_among_the_choices_before_it_gets_anything") {
        return;
    }
    let mut f = Fixture::fork();
    f.compose(PUSH);
    let other = "https://github.com/acme/other.git";
    git(&f.repo, &["remote", "set-url", "origin", other]);
    f.confirm("Push & Create PR in team/app", 1);
    f.wait("feature or its origin changed. Nothing was sent.");
    assert!(f.sent().is_empty() && f.remote_head().is_empty());
    f.window
        .get_by_label_contains("Pushes feature to origin (acme/other)");
    f.window.get_by_label("team/app (upstream)");
    assert!(f.window.query_by_label("acme/app (origin)").is_none());
    f.window.get_by_label("acme/other (origin)").click();
    f.wait("then creates a pull request in acme/other.");
}

#[test]
fn an_upstream_that_cannot_be_read_is_told_in_the_form_for_origin() {
    if !isolated("an_upstream_that_cannot_be_read_is_told_in_the_form_for_origin") {
        return;
    }
    let mut f = Fixture::fork();
    f.github.lock().unwrap().hidden = true;
    f.compose(PUSH);
    f.window
        .get_by_label_contains("team/app could not be read.");
    f.window
        .get_by_label("Pushes feature to origin, then creates a pull request in acme/app.");
    assert!(f.window.query_by_label_contains("(origin)").is_none());
    f.confirm(PUSH, 1);
    f.wait_created();
    f.sent_only_to("acme/app");
}

#[test]
fn the_list_of_a_fork_has_the_same_form() {
    if !isolated("the_list_of_a_fork_has_the_same_form") {
        return;
    }
    let f = Fixture::fork();
    let mut list = Harness::builder()
        .with_size(egui::vec2(700.0, 900.0))
        .build_ui_state(
            |ui, pane: &mut Pulls| {
                pane.show(ui, false, None);
            },
            Pulls::unloaded_tasks(&f.repo),
        );
    let wait = |list: &mut Harness<'static, Pulls>, done: fn(&Pulls) -> bool| {
        let until = Instant::now() + LIMIT;
        while !done(list.state()) {
            assert!(Instant::now() < until);
            list.run_steps(2);
            std::thread::sleep(Duration::from_millis(10));
        }
        list.run_steps(2);
    };
    list.get_by_label("New pull request").click();
    list.run_steps(2);
    wait(&mut list, |pane| pane.draft.is_some());
    list.get_by_label(
        "Pushes feature to origin (acme/app), then creates a pull request in team/app.",
    );
    let button = "Push & Create PR in team/app";
    // The longest name a button takes still fits a narrow window.
    let long = format!("team/{}", "a".repeat(35));
    let plan = |pane: &mut Pulls, repo: &str| {
        let pushed = pane.draft.as_mut().unwrap().pushed.as_mut().unwrap();
        repo.clone_into(&mut pushed.plan.repo);
        repo.clone_into(&mut pushed.choices[0]);
    };
    plan(list.state_mut(), &long);
    list.set_size(egui::vec2(300.0, 900.0));
    list.run_steps(3);
    for label in [
        format!("Push & Create PR in {long}"),
        format!("{long} (upstream)"),
        "Cancel".into(),
    ] {
        let rect = list.get_by_label(&label).rect();
        assert!(
            rect.left() >= 0.0 && rect.right() <= 300.0,
            "{label} {rect}"
        );
    }
    plan(list.state_mut(), "team/app");
    list.set_size(egui::vec2(700.0, 900.0));
    list.run_steps(3);
    list.get_by_label(button).click();
    list.run_steps(2);
    // Nobody but the page itself takes the answer.
    wait(&mut list, |pane| pane.draft.is_none());
    assert!(list.state().list_stale);
    assert_eq!(list.state().expected.as_deref(), Some("team/app"));
    f.sent_only_to("team/app");
}

#[test]
fn the_checks_panel_opens_the_same_form() {
    if !isolated("the_checks_panel_opens_the_same_form") {
        return;
    }
    let mut f = Fixture::new();
    f.window.state_mut().checks = true;
    f.compose(PUSH);
    // It is the one of Source Control, with what was typed.
    f.window.state_mut().checks = false;
    f.window.run_steps(3);
    let title = (f.window).get_by_role_and_label(egui::accesskit::Role::TextInput, "Title");
    assert_eq!(title.value().as_deref(), Some("Count to two by hand"));
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.sent().len(), 1);
}

#[test]
fn unpushed_commits_are_pushed_before_creating_even_when_the_form_is_left() {
    if !isolated("unpushed_commits_are_pushed_before_creating_even_when_the_form_is_left") {
        return;
    }
    let mut f = Fixture::new();
    let open = write::Writing {
        open: true,
        ..Default::default()
    };
    open.lend(&f.window.ctx);
    git(&f.repo, &["push", "-qu", "origin", "feature"]);
    f.window.state_mut().review.invalidate();
    f.wait_offer("Create PR");
    f.commit("Count to three");
    f.compose(PUSH);
    // The text is still there after a look at the staged changes.
    f.window.get_by_label("Unstaged").click();
    f.window.run_steps(3);
    assert!(f.window.query_by_label(FORM).is_none());
    f.window.get_by_label(PUSH).click();
    f.wait(FORM);
    f.confirm(PUSH, 1);
    f.window.get_by_label("Unstaged").click();
    f.wait_created();
    assert_eq!(f.remote_head(), f.head());
    assert_eq!(f.sent().len(), 1);
    assert_eq!(f.sent()[0]["title"], "Count to three by hand");
    // Its page comes up neither over what is looked at now nor when the list is opened later.
    let list = f.window.get_all_by_label("Pull requests").next();
    list.unwrap().click();
    f.window.run_steps(3);
    assert_eq!(f.window.state().page, None);
}

#[test]
fn a_form_starts_from_the_template_and_the_defaults_and_opens_the_new_page() {
    if !isolated("a_form_starts_from_the_template_and_the_defaults_and_opens_the_new_page") {
        return;
    }
    let mut f = Fixture::new();
    let defaults = write::Writing {
        as_draft: true,
        open: true,
        ..Default::default()
    };
    defaults.lend(&f.window.ctx);
    git(&f.repo, &["switch", "-q", "main"]);
    std::fs::write(f.repo.join("PULL_REQUEST_TEMPLATE.md"), "## Why\n").unwrap();
    git(&f.repo, &["add", "."]);
    git(&f.repo, &["commit", "-qm", "Ask why"]);
    git(&f.repo, &["push", "-q", "origin", "main"]);
    git(&f.repo, &["switch", "-q", "feature"]);
    f.window.state_mut().review.invalidate();
    f.compose(PUSH);
    // Generating needs an agent, and there is none here.
    let generate = f.window.get_by_label("Generate title and description");
    assert!(generate.accesskit_node().is_disabled());
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.sent()[0]["draft"], true);
    assert_eq!(f.sent()[0]["body"], "## Why\nBecause.");
    let page = f.window.state().page.as_deref();
    assert_eq!(page, Some("https://github.com/acme/app/pull/7"));
}

#[test]
fn a_diverged_branch_sends_nothing() {
    if !isolated("a_diverged_branch_sends_nothing") {
        return;
    }
    let mut f = Fixture::new();
    f.compose(PUSH);
    // Someone publishes other work under the same name while the form is open.
    let mine = f.head();
    git(&f.repo, &["switch", "-q", "--detach", "main"]);
    git(&f.repo, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    let theirs = f.head();
    git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    git(&f.repo, &["switch", "-q", "feature"]);
    assert_eq!(f.head(), mine);
    f.confirm(PUSH, 1);
    f.wait("Use Pull or Sync in Source Control");
    assert_eq!(f.remote_head(), theirs);
    assert!(f.sent().is_empty());
    // Once the tracking ref knows, Source Control says so instead of offering it.
    git(&f.repo, &["branch", "-u", "origin/feature"]);
    f.window.state_mut().review.invalidate();
    f.wait("have diverged");
}

#[test]
fn a_rejected_push_creates_nothing_and_keeps_the_text() {
    if !isolated("a_rejected_push_creates_nothing_and_keeps_the_text") {
        return;
    }
    let mut f = Fixture::new();
    f.compose(PUSH);
    // Git refuses a branch below a name that is already a branch.
    git(&f.bare, &["update-ref", "refs/heads/feature/x", "main"]);
    f.confirm(PUSH, 1);
    f.wait("The server refused the push");
    assert!(f.sent().is_empty());
    f.window.get_by_label_contains("Pushes feature to origin");
    git(&f.bare, &["update-ref", "-d", "refs/heads/feature/x"]);
    // Git cannot note the upstream now. That is not a failed push.
    std::fs::write(f.repo.join(".git/config.lock"), "").unwrap();
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.sent()[0]["title"], "Count to two by hand");
    assert_eq!(f.sent()[0]["body"], "Because.");
}

#[test]
fn a_refused_creation_after_the_push_retries_only_the_creation() {
    if !isolated("a_refused_creation_after_the_push_retries_only_the_creation") {
        return;
    }
    let mut f = Fixture::new();
    f.github.lock().unwrap().next = Some(OnCreate::Refuse(422));
    f.compose(PUSH);
    f.confirm(PUSH, 1);
    f.wait("Push succeeded, but PR creation failed: GitHub refused it.");
    assert_eq!(f.remote_head(), f.head());
    // A second push would fail now.
    git(&f.repo, &["config", "remote.origin.receivepack", "false"]);
    f.confirm("Create PR", 1);
    f.wait_created();
    let sent = f.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
}

#[test]
fn a_lost_reply_finds_the_pull_request_instead_of_creating_a_second() {
    if !isolated("a_lost_reply_finds_the_pull_request_instead_of_creating_a_second") {
        return;
    }
    let mut f = Fixture::new();
    f.github.lock().unwrap().next = Some(OnCreate::LoseReply);
    f.compose(PUSH);
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.sent().len(), 1);
    // Asked again before the list is read again, it opens that one.
    f.wait_offer("Create PR");
    f.window.get_by_label("Create PR").click();
    for _ in 0..50 {
        f.window.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
        assert!(f.window.query_by_label(FORM).is_none());
    }
    assert_eq!(f.sent().len(), 1);
}

#[test]
fn a_branch_or_origin_switched_before_confirming_is_asked_again() {
    if !isolated("a_branch_or_origin_switched_before_confirming_is_asked_again") {
        return;
    }
    let mut f = Fixture::new();
    f.compose(PUSH);
    git(&f.repo, &["switch", "-qc", "other"]);
    f.confirm(PUSH, 1);
    f.wait("The checked-out branch changed from feature to other. Nothing was sent.");
    assert!(f.remote_head().is_empty() && f.sent().is_empty());
    git(&f.repo, &["switch", "-q", "feature"]);
    f.confirm(PUSH, 1);
    f.wait("changed from other to feature");
    let moved = f.bare.with_file_name("moved.git");
    git(&f.repo, &["init", "-q", "--bare", moved.to_str().unwrap()]);
    git(
        &f.repo,
        &["config", "remote.origin.pushurl", moved.to_str().unwrap()],
    );
    f.confirm(PUSH, 1);
    f.wait("feature or its origin changed. Nothing was sent.");
    assert!(git(&moved, &["for-each-ref"]).is_empty() && f.sent().is_empty());
}

#[test]
fn work_moved_after_the_last_read_is_not_pushed() {
    if !isolated("work_moved_after_the_last_read_is_not_pushed") {
        return;
    }
    let mut f = Fixture::new();
    let published = |f: &Fixture| git(&f.bare, &["for-each-ref", "--format=%(refname)"]);
    f.compose(PUSH);
    f.meanwhile(&[&["commit", "-q", "--allow-empty", "-m", "not confirmed"]]);
    f.confirm(PUSH, 1);
    f.wait("feature has a different last commit now. Nothing was sent.");
    assert_eq!(published(&f), "refs/heads/main");
    f.meanwhile(&[&["switch", "-qc", "other"]]);
    f.confirm(PUSH, 1);
    f.wait("changed from feature to other. Nothing was sent.");
    assert_eq!(published(&f), "refs/heads/main");
    assert!(f.sent().is_empty());
    git(&f.repo, &["switch", "-q", "feature"]);
    f.confirm(PUSH, 1);
    f.wait("changed from other to feature");
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.remote_head(), f.head());
    let upstream = ["rev-parse", "--abbrev-ref", "feature@{upstream}"];
    assert_eq!(git(&f.repo, &upstream), "origin/feature");
}

#[test]
fn a_guessed_default_branch_does_not_hide_the_offer() {
    if !isolated("a_guessed_default_branch_does_not_hide_the_offer") {
        return;
    }
    let mut f = Fixture::new();
    git(&f.repo, &["branch", "master", "main"]);
    git(&f.repo, &["switch", "-q", "main"]);
    f.window.state_mut().review.invalidate();
    f.wait("Branch main");
    f.wait_offer(PUSH);
}

#[test]
fn it_is_not_offered_on_the_default_branch_a_detached_head_or_without_github() {
    if !isolated("it_is_not_offered_on_the_default_branch_a_detached_head_or_without_github") {
        return;
    }
    let mut f = Fixture::new();
    git(
        &f.repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    f.wait(PUSH);
    let prepare = [
        &["switch", "-q", "main"][..],
        &["switch", "-q", "--detach", "feature"],
        &["switch", "-q", "feature"],
        &["remote", "set-url", "origin", "https://example.invalid/a/b"],
    ];
    for (args, offered) in prepare.into_iter().zip([false, false, true, false]) {
        git(&f.repo, args);
        f.window.state_mut().review.invalidate();
        let shown = (0..500).any(|_| {
            f.window.run_steps(2);
            std::thread::sleep(Duration::from_millis(10));
            f.window.query_by_label(PUSH).is_some() == offered
        });
        assert!(shown, "{args:?}");
    }
}

#[test]
fn a_known_open_pull_request_is_opened_instead() {
    if !isolated("a_known_open_pull_request_is_opened_instead") {
        return;
    }
    let mut f = Fixture::new();
    let mut known = ruca_workspace::github::sidebar::Reviews::default();
    known.open.push(ruca_workspace::github::PullRequest {
        number: 12,
        title: "Count".into(),
        head_ref_name: "feature".into(),
        base_ref_name: "main".into(),
        is_draft: false,
    });
    f.window.state_mut().review.known_pulls = known.into();
    f.wait("Open PR #12");
    assert!(f.window.query_by_label(PUSH).is_none());
    // The pull request the user linked goes before the branch's own.
    f.window.state_mut().review.pull_link = Some(ruca_workspace::workspace_meta::PullLink {
        repo: "a/b".into(),
        number: 40,
        ..Default::default()
    });
    f.wait("Open PR #40");
}

#[test]
fn the_reason_nothing_can_be_created_is_not_replaced_by_the_list() {
    let pane = Pulls {
        path: "offline-project-that-does-not-exist".into(),
        list_stale: true,
        error: Some(io::Error::other("Commit a change first.")),
        ..Default::default()
    };
    let mut h = Harness::new_ui_state(
        |ui, pane: &mut Pulls| {
            pane.show(ui, false, None);
        },
        pane,
    );
    h.run_steps(4);
    h.get_by_label_contains("Commit a change first.");
    assert!(h.state().pending.is_none());
}

#[test]
fn a_page_made_for_a_form_that_just_left_the_view_never_opens() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = Harness::new_ui_state(
        |ui, (pulls, shown, page): &mut (Pulls, bool, Option<String>)| {
            if *shown {
                *page = pulls.show(ui, false, None).or(page.take());
            }
        },
        (Pulls::unloaded_tasks(dir.path()), true, None),
    );
    let open = write::Writing {
        open: true,
        ..Default::default()
    };
    open.lend(&window.ctx);
    let ctx = window.ctx.clone();
    for left in [true, false] {
        window.state_mut().1 = true;
        window.run_steps(2);
        window.state_mut().0.created("acme/app", 7, &ctx);
        window.state_mut().1 = !left;
        window.run_steps(1);
        window.state_mut().1 = true;
        window.run_steps(2);
        assert_eq!(window.state().2.is_none(), left);
    }
}
