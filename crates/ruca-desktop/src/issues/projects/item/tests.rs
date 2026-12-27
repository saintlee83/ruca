use super::super::{
    Choice, Projects, Read, Selection,
    data::{Project as Board, ProjectViews, Table as Data, View as SavedView},
    tests::{Page, page},
};
use super::*;
use crate::{Form, Store};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::people::{Change, Kind, Part};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

type Sent = Arc<Mutex<Vec<Change>>>;

fn identity(host: &str) -> Value {
    json!({"id":"P","host":host,"owner":"acme",
        "ownerType":"organization","number":12,"title":"Road safety"})
}

fn board(host: &str) -> Board {
    serde_json::from_value(identity(host)).unwrap()
}

fn saved_view() -> SavedView {
    serde_json::from_value(json!({"id":"V","name":"Plan","layout":"TABLE_LAYOUT","number":3}))
        .unwrap()
}

fn data(host: &str) -> Data {
    let field = |id: &str, kind: &str, name: &str| json!({"kind":"field","dataType":kind,"id":id,"name":name});
    let row = |id: &str, kind: &str, content: Value| {
        json!({"id":id,"itemType":kind,"content":content,
            "fieldValuesByFieldId":{"E":{"kind":"number","number":3}}})
    };
    let reply = json!({"ok":true,"data":{"project":identity(host),"totalCount":4,"parentFieldDropped":false,
    "selectedView":{"id":"V","number":3,"name":"Plan","layout":"TABLE_LAYOUT",
        "fields":[field("T","TITLE","Title"),field("E","NUMBER","Estimate"),field("N","TEXT","Note")]},
    "rows":[
        row("A","ISSUE",json!({"title":"Fix crash","number":4,"repository":"team/web"})),
        row("B","PULL_REQUEST",json!({"title":"Update docs","number":8,"repository":"team/web"})),
        row("C","DRAFT_ISSUE",json!({"title":"Next steps","body":"A **bold** plan"})),
        row("D","REDACTED",json!({"title":"Hidden","number":9,"repository":"hidden/repo"})),
    ]}});
    Data::from_reply(&board(host), &saved_view(), reply).unwrap()
}

fn list(host: &str) -> ProjectViews {
    ProjectViews {
        project: board(host),
        views: vec![saved_view()],
    }
}

fn window(host: &str) -> Harness<'static, Page> {
    page(list(host), data(host))
}

/// The answer of GitHub's issues API about a row.
fn answer(number: u64, changes: Value) -> Value {
    let mut item = json!({"id":number + 80,"number":number,"title":"Fix crash","state":"open",
        "body":"It **stops** at once","user":{"login":"ada"},"labels":[{"name":"bug"}],
        "assignees":[{"login":"lin"}],"comments":1,"updated_at":"2026-01-01T08:00:00Z",
        "repository_url":"https://api.github.com/repos/team/web"});
    for (key, value) in changes.as_object().unwrap() {
        item[key] = value.clone();
    }
    item
}

fn reply_to(open: &mut Open, item: Value) {
    let comments = json!([{"id":1,"body":"Seen here too","user":{"login":"bob"},
        "created_at":"2026-01-01T09:00:00Z"}]);
    open.details.answer(&mut open.issue, item, comments);
}

fn opened(projects: &mut Projects) -> &mut Open {
    let selection = projects.selection.as_mut().unwrap();
    selection.item.as_mut().expect("no item is open")
}

fn click<S>(ui: &mut Harness<'_, S>, name: &str) {
    let pos = ui.get_by_label(name).rect().center();
    ui.input_mut().events.push(egui::Event::PointerMoved(pos));
    ui.run_steps(1);
    for pressed in [true, false] {
        ui.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

fn wait<S>(ui: &mut Harness<'_, S>, done: impl Fn(&mut S) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done(ui.state_mut()) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

/// The item of `row`, read from GitHub as `item`.
fn read(row: &str, item: Value) -> Harness<'static, Page> {
    let mut ui = window("github.com");
    click(&mut ui, row);
    wait(&mut ui, |page| !opened(&mut page.projects).busy());
    reply_to(opened(&mut ui.state_mut().projects), item);
    ui.run_steps(3);
    ui
}

fn fake(ui: &mut Harness<'_, Page>) -> (Sent, mpsc::Sender<io::Result<Value>>) {
    let open = opened(&mut ui.state_mut().projects);
    let item = open.issue.item(Remote::Project).unwrap();
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let editor = people::editor(&ui.ctx, &item);
    editor.lock().unwrap().fake = Some(Arc::new(move |change| {
        log.lock().unwrap().push(change.clone());
        replies.lock().unwrap().recv().unwrap()
    }));
    (sent, reply)
}

fn settle(ui: &mut Harness<'_, Page>) {
    let item = opened(&mut ui.state_mut().projects)
        .issue
        .item(Remote::Project);
    let editor = people::editor(&ui.ctx, &item.unwrap());
    wait(ui, |_| !editor.lock().unwrap().sending());
}

#[test]
fn an_item_opens_with_its_text_comments_and_fields_once_it_is_read() {
    let mut ui = window("github.com");
    click(&mut ui, "#4  Fix crash");
    ui.get_by_label("Issue #4");
    ui.get_by_label("team/web");
    wait(&mut ui, |page| !opened(&mut page.projects).busy());
    // The read failed. Until it works nothing here can be changed or started.
    ui.get_by_label("Retry");
    ui.get_by_label("Fix crash");
    for name in ["Edit title", "Post comment", "Edit description"] {
        assert!(ui.query_by_label(name).is_none(), "{name}");
    }
    click(&mut ui, "Start workspace");
    assert!(opened(&mut ui.state_mut().projects).start.is_none());

    reply_to(
        opened(&mut ui.state_mut().projects),
        answer(4, json!({"title":"Fix the crash"})),
    );
    ui.run_steps(3);
    for name in ["Fix the crash", "stops", "Seen here too", "Estimate", "3"] {
        ui.get_by_label(name);
    }
    ui.get_by_label("@ada opened this issue");
    // A field without a value is left out.
    assert!(ui.query_by_label("Note").is_none());
    // The table shows the old title, so it is read again.
    click(&mut ui, "Back");
    let selection = ui.state().projects.selection.as_ref().unwrap();
    assert!(selection.item.is_none());
    assert!(!matches!(selection.table, Read::Ready(_)));
}

#[test]
fn an_item_that_did_not_change_leaves_the_table_as_it_was() {
    let mut ui = read("#4  Fix crash", answer(4, json!({})));
    click(&mut ui, "Back");
    let selection = ui.state().projects.selection.as_ref().unwrap();
    assert!(matches!(selection.table, Read::Ready(_)) && !selection.stale);
    ui.get_by_label("#4  Fix crash");
}

#[test]
fn a_title_that_could_not_be_saved_is_still_there_and_the_table_follows_one_that_was() {
    let mut ui = read("#4  Fix crash", answer(4, json!({})));
    let (sent, reply) = fake(&mut ui);
    click(&mut ui, "Edit title");
    let input = egui::accesskit::Role::TextInput;
    ui.get_by_role(input).click();
    ui.run_steps(2);
    let field = egui::Event::Text(" at start".into());
    ui.input_mut().events.push(egui::Event::Key {
        key: egui::Key::End,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    });
    ui.input_mut().events.push(field);
    ui.run_steps(2);
    click(&mut ui, "Save title");
    // The table could not show a change that is confirmed after it was read.
    click(&mut ui, "Back");
    ui.get_by_label("Issue #4");
    let refused = "Another account is selected.";
    reply.send(Err(io::Error::other(refused))).unwrap();
    settle(&mut ui);
    ui.get_by_label(refused);
    assert!(ui.query_all_by_value("Fix crash at start").next().is_some());
    click(&mut ui, "Save title");
    let saved = json!({"title":"Fix crash at start","updated_at":"2026-01-02T08:00:00Z"});
    reply.send(Ok(answer(4, saved))).unwrap();
    settle(&mut ui);
    ui.get_by_label("Fix crash at start");
    assert!(ui.query_by_label("Save title").is_none());
    let change = Change::Edit {
        part: Part::Title,
        before: "Fix crash".into(),
        after: "Fix crash at start".into(),
    };
    assert_eq!(*sent.lock().unwrap(), [change.clone(), change]);
    click(&mut ui, "Back");
    let selection = ui.state().projects.selection.as_ref().unwrap();
    assert!(!matches!(selection.table, Read::Ready(_)));
}

#[test]
fn labels_and_assignees_are_changed_as_on_the_page_of_an_issue() {
    let mut ui = read("#4  Fix crash", answer(4, json!({})));
    let (sent, reply) = fake(&mut ui);
    let item = opened(&mut ui.state_mut().projects)
        .issue
        .item(Remote::Project);
    let editor = people::editor(&ui.ctx, &item.unwrap());
    for (picker, name, change, after) in [
        (
            "Edit labels",
            "docs",
            Change::Add(Kind::Label, "docs".into()),
            json!({"labels":[{"name":"bug"},{"name":"docs"}],"updated_at":"2026-01-02T08:00:00Z"}),
        ),
        (
            "Edit assignees",
            "sam",
            Change::Add(Kind::Assignee, "sam".into()),
            json!({"labels":[{"name":"bug"},{"name":"docs"}],
                "assignees":[{"login":"lin"},{"login":"sam"}],"updated_at":"2026-01-03T08:00:00Z"}),
        ),
    ] {
        click(&mut ui, picker);
        editor.lock().unwrap().offer(&[name], false);
        ui.run_steps(2);
        click(&mut ui, name);
        reply.send(Ok(answer(4, after))).unwrap();
        settle(&mut ui);
        assert_eq!(sent.lock().unwrap().pop(), Some(change));
    }
    ui.get_by_label("bug · docs");
    ui.get_by_label("lin · sam");
}

#[test]
fn a_pull_request_has_the_same_page_without_a_state_to_change() {
    let pull = json!({"title":"Update docs","pull_request":{},"draft":true});
    let mut ui = read("#8  Update docs", answer(8, pull));
    ui.get_by_label("Pull request #8");
    ui.get_by_label("Draft");
    ui.get_by_label("@ada opened this pull request");
    ui.get_by_label("Edit title");
    ui.get_by_label("Post comment");
    let home = Search::Done(Some((
        Project {
            path: "elsewhere".into(),
            name: "web".into(),
            kind: ProjectKind::Git,
        },
        "upstream",
        false,
    )));
    click(&mut ui, "Start workspace");
    // It is looked for again, by the window.
    let open = opened(&mut ui.state_mut().projects);
    assert!(open.start.is_some() && matches!(open.home, Search::Wanted));
    open.home = home;
    ui.run_steps(2);
    let start = ui.state_mut().start.take().unwrap();
    let review = start.task.unwrap().review.unwrap();
    assert_eq!((&*review.repo, review.number), ("team/web", 8));
    assert_eq!(review.remote, Some("upstream"));

    // Changes made on the page of the pull request, whose answers tell less of the state.
    let item = opened(&mut ui.state_mut().projects)
        .issue
        .item(Remote::Project)
        .unwrap();
    let (_, reply) = fake(&mut ui);
    let editor = people::editor(&ui.ctx, &item);
    let description = Change::Edit {
        part: Part::Description,
        before: "It **stops** at once".into(),
        after: "It runs".into(),
    };
    for (change, after) in [
        (
            Change::Add(Kind::Label, "docs".into()),
            json!({"labels":[{"name":"docs"}],"updated_at":"2026-01-02T08:00:00Z"}),
        ),
        (
            description,
            json!({"labels":[{"name":"docs"}],"body":"It runs",
                "updated_at":"2026-01-03T08:00:00Z"}),
        ),
    ] {
        let path = Path::new("offline");
        editor.lock().unwrap().send(&ui.ctx, path, &item, change);
        reply.send(Ok(answer(8, after))).unwrap();
        settle(&mut ui);
        ui.get_by_label("docs");
        ui.get_by_label("Draft");
    }
    ui.get_by_label("It runs");
}

#[test]
fn drafts_restricted_items_and_other_servers_have_no_page_of_an_issue() {
    let mut ui = window("github.com");
    click(&mut ui, "Next steps");
    ui.get_by_label("Back to view");
    // Its text is Markdown, not the signs of it.
    ui.get_by_label("bold");
    assert!(ui.query_by_label("Start workspace").is_none());
    click(&mut ui, "Back to view");
    click(&mut ui, "Restricted item");
    assert!(ui.query_by_label("Back to view").is_none());
    let selection = ui.state().projects.selection.as_ref().unwrap();
    assert!(selection.item.is_none() && selection.detail.is_none());

    let mut ui = window("github.example.com");
    click(&mut ui, "#4  Fix crash");
    ui.get_by_label("Back to view");
    assert!(ui.query_by_label("Start workspace").is_none());
}

#[test]
fn unsent_text_waits_in_its_own_workspace_and_a_page_without_any_does_not() {
    for text in ["", "My answer"] {
        let mut ui = read("#4  Fix crash", answer(4, json!({})));
        let projects = &mut ui.state_mut().projects;
        opened(projects).details.write_comment(text);
        let back = std::mem::take(projects).park();
        assert_eq!(back.is_some(), !text.is_empty());
        let Some(mut back) = back else { continue };
        let mut unsent = vec![];
        back.unsent(&mut unsent);
        assert_eq!(unsent.len(), 1);
        assert!(back.selection.as_ref().unwrap().stale);
        assert!(matches!(opened(&mut back).home, Search::Wanted));
        ui.state_mut().projects = back;
        ui.run_steps(2);
        ui.get_by_label("Issue #4");
        assert!(ui.query_all_by_value(text).next().is_some());
        // Leaving asks first.
        click(&mut ui, "Back");
        ui.get_by_label("Discard unsent changes to this issue?");
        click(&mut ui, "Discard drafts");
        assert!(ui.query_by_label("Issue #4").is_none());
    }
}

fn git(path: &Path, args: &[&str]) {
    let mut git = std::process::Command::new("git");
    let done = git.current_dir(path).args(args).status().unwrap();
    assert!(done.success());
}

/// Tasks in the project "api", which has no remote, so nothing can be read from GitHub. An
/// issue of team/web is open, which "web" has as `remote`.
fn desktop(root: &Path, remote: Option<&str>) -> io::Result<Harness<'static, Desktop>> {
    let store = Store::new(root.join("profile"));
    for name in ["api", "fork", "web"] {
        let path = root.join(name);
        std::fs::create_dir(&path)?;
        git(&path, &["init", "-q", "-b", "main"]);
        if let Some(remote) = remote.filter(|_| name != "api") {
            // The one that only has it as its upstream comes first.
            let remote = if name == "fork" { "upstream" } else { remote };
            let url = "https://github.com/Team/web.git";
            git(&path, &["remote", "add", remote, url]);
        }
        store.add(&path)?;
    }
    let mut app = Desktop::new(store)?;
    app.page = crate::Page::Tasks;
    app.listings_stale = false;
    app.agents.clear();
    app.tasks.view = View::Projects;
    app.tasks.source = Source::GitHub;
    let path = app.projects[0].path.clone();
    assert_eq!(app.projects[0].name, "api");
    app.project = Some(app.projects[0].clone());
    app.tasks.path = path.clone();
    let mut selection = Selection::new(Choice::Card(board("github.com")));
    selection.views = Read::Ready(list("github.com"));
    selection.select(0);
    selection.table = Read::Ready(data("github.com"));
    app.tasks.projects.selection = Some(Box::new(selection));
    let mut ui = Harness::builder()
        .with_size(egui::vec2(1150.0, 680.0))
        .build_ui_state(
            move |ui, app: &mut Desktop| {
                // A form would look at the repository.
                if app.form.is_none() {
                    app.tasks_page(ui, path.clone());
                }
            },
            app,
        );
    crate::configure_style(&ui.ctx);
    ui.run_steps(3);
    click(&mut ui, "#4  Fix crash");
    wait(&mut ui, |app| !opened(&mut app.tasks.projects).busy());
    let open = opened(&mut ui.state_mut().tasks.projects);
    reply_to(open, answer(4, json!({})));
    ui.run_steps(3);
    Ok(ui)
}

#[test]
fn a_workspace_for_an_item_starts_in_the_project_that_has_its_repository() -> io::Result<()> {
    for (remote, expected) in [("origin", "web"), ("upstream", "fork")] {
        let root = tempfile::tempdir()?;
        let mut ui = desktop(root.path(), Some(remote))?;
        click(&mut ui, "Start workspace");
        wait(&mut ui, |app| app.form.is_some());
        let app = ui.state();
        let Some(Form::Worktree {
            project,
            prompt,
            source,
            from_issue,
            full_access,
            ..
        }) = &app.form
        else {
            panic!("no workspace form");
        };
        assert_eq!(project.name, expected);
        assert!(prompt.starts_with("Work on GitHub issue #4: Fix crash"));
        let url = "https://github.com/team/web/issues/4";
        assert_eq!(source.task.as_ref().unwrap().url, url);
        assert!(*from_issue && !*full_access);
        // The page the user is on stays.
        assert_eq!(app.project.as_ref().unwrap().name, "api");
        // Both have it as their upstream, so which one was taken is said.
        let said = crate::toast::said(&ui.ctx);
        let folder = project.path.display().to_string();
        assert_eq!(said.len(), usize::from(remote == "upstream"));
        assert!(said.iter().all(|text| text.contains(&folder)));
    }
    Ok(())
}

#[test]
fn a_repository_that_no_project_has_is_named_and_can_be_added() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut ui = desktop(root.path(), None)?;
    let ask = |ui: &mut Harness<'_, Desktop>| {
        click(ui, "Start workspace");
        wait(ui, |app| opened(&mut app.tasks.projects).missing);
        ui.get_by_label("Repository not in Ruca");
        ui.get_by_label_contains("team/web is no project in Ruca.");
        assert!(ui.state().form.is_none());
    };
    ask(&mut ui);
    crate::controls::dialog_tests::gets_low_again(&mut ui);
    click(&mut ui, "Cancel");
    assert!(ui.query_by_label("Repository not in Ruca").is_none());
    ask(&mut ui);
    ui.key_press(egui::Key::Escape);
    ui.run_steps(3);
    assert!(ui.query_by_label("Repository not in Ruca").is_none());
    ui.get_by_label("Issue #4");
    ask(&mut ui);
    click(&mut ui, "Add project");
    assert!(matches!(ui.state().form, Some(Form::Project { .. })));
    // It was added in the meantime.
    let web = root.path().join("web");
    let url = "https://github.com/team/web";
    git(&web, &["remote", "add", "origin", url]);
    ui.state_mut().form = None;
    ui.run_steps(3);
    assert!(ui.query_by_label("Repository not in Ruca").is_none());
    click(&mut ui, "Start workspace");
    wait(&mut ui, |app| app.form.is_some());
    assert!(
        matches!(&ui.state().form, Some(Form::Worktree { project, .. }) if project.name == "web")
    );
    Ok(())
}

#[test]
fn the_columns_of_a_table_are_there_again_after_a_restart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    let mut app = Desktop::new(store.clone())?;
    let columns = r#"{"P:V":{"widths":{"E":154},"hidden":["N"]}}"#;
    app.tasks.table_columns = serde_json::from_str(columns)?;
    let saved = app.snapshot(&egui::Context::default());
    let text = serde_json::to_string(&saved)?;
    std::fs::write(root.path().join("profile").join("desktop.json"), text)?;
    let again = Desktop::new(store)?;
    assert!(again.tasks.table_columns == app.tasks.table_columns);
    Ok(())
}
