use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use std::{sync::mpsc, time::Duration};

fn listed(kind: Kind, name: &str) -> Row {
    Row {
        kind,
        id: name.to_lowercase(),
        name: name.into(),
        detail: String::new(),
        color: None,
        cells: vec!["Fact".into()],
        url: link("https://linear.app/acme/item"),
    }
}

fn fake_list(
    _: &Path,
    source: &Source,
    team: Option<&str>,
    term: &str,
    after: Option<&str>,
) -> io::Result<Rows> {
    let (rows, next) = match (source, team, term, after) {
        (_, Some("empty"), ..) => (vec![], None),
        (_, Some("broken"), ..) => return Err(io::Error::other("Linear returned HTTP 500")),
        (Source::Projects, _, "beta", None) => (vec![listed(Kind::Project, "Beta")], None),
        (Source::Projects, _, _, None) => {
            (vec![listed(Kind::Project, "Alpha")], Some("two".into()))
        }
        (Source::Projects, _, _, Some("two")) => (vec![listed(Kind::Project, "Gone")], None),
        (Source::Views, ..) => (
            vec![
                listed(Kind::IssueView, "Bugs"),
                listed(Kind::ProjectView, "Roadmap"),
            ],
            None,
        ),
        (Source::ViewProjects(id), None, ..) if id == "roadmap" => {
            (vec![listed(Kind::Project, "Inner")], None)
        }
        _ => panic!("unexpected list"),
    };
    Ok(Rows { rows, next })
}

fn fake_issues(_: &Path, kind: Kind, id: &str, _: Option<&str>) -> io::Result<Page> {
    if id == "gone" {
        present(Err(io::ErrorKind::NotFound.into()), "project")?;
    }
    card_page(&json!({"nodes":[{
        "id":"i1","identifier":"ENG-1","title":format!("{kind:?} {id}"),"state":{"name":"Todo"}
    }]}))
}

const FAKE: Reads = Reads {
    list: fake_list,
    issues: fake_issues,
    detail: |_, _| Err(io::Error::other("no detail")),
};

struct Demo {
    browser: Browser,
    source: Source,
    team: Option<String>,
    opened: Option<String>,
}

fn demo(source: Source, team: Option<&str>) -> Harness<'static, Demo> {
    let mut markdown = egui_commonmark::CommonMarkCache::default();
    Harness::builder()
        .with_size(vec2(1000.0, 500.0))
        .build_ui_state(
            move |ui, demo: &mut Demo| {
                if !demo.browser.is_open() {
                    demo.browser.search(ui);
                }
                let (_, url) = demo.browser.show(
                    ui,
                    Path::new("/fake"),
                    &mut markdown,
                    &demo.source,
                    demo.team.clone(),
                    FAKE,
                );
                demo.opened = url.or(demo.opened.take());
            },
            Demo {
                browser: Browser::default(),
                source,
                team: team.map(str::to_owned),
                opened: None,
            },
        )
}

fn wait(h: &mut Harness<'_, Demo>, label: &str) {
    for _ in 0..12_000 {
        h.run_steps(2);
        if h.query_by_label(label).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    h.get_by_label(label);
}

fn click(h: &mut Harness<'_, Demo>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
}

#[test]
fn projects_page_search_and_open_their_own_issues() {
    let mut h = demo(Source::Projects, None);
    wait(&mut h, "Alpha · Fact");
    click(&mut h, "Open Alpha in Linear");
    assert!(h.state().opened.is_some() && !h.state().browser.is_open());
    click(&mut h, "Alpha · Fact");
    wait(&mut h, "ENG-1  Project alpha · Todo · Unassigned");
    click(&mut h, "Back to projects");
    wait(&mut h, "Alpha · Fact");
    click(&mut h, "Next");
    wait(&mut h, "Gone · Fact");
    click(&mut h, "Gone · Fact");
    wait(
        &mut h,
        "This project was deleted in Linear, or this account can no longer see it. Go back and refresh the list.",
    );
    h.get_by_label("Retry");
    click(&mut h, "Back to projects");
    h.get_by_label("Page 2");
    h.get_by_role(egui::accesskit::Role::TextInput).click();
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text("beta".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    wait(&mut h, "Beta · Fact");
    assert!(h.state().browser.cursors.is_empty());
}

#[test]
fn a_project_view_opens_projects_and_an_issue_view_opens_issues() {
    let mut h = demo(Source::Views, None);
    wait(&mut h, "Bugs · Fact");
    click(&mut h, "Bugs · Fact");
    wait(&mut h, "ENG-1  IssueView bugs · Todo · Unassigned");
    click(&mut h, "Back to views");
    wait(&mut h, "Roadmap · Fact");
    click(&mut h, "Roadmap · Fact");
    wait(&mut h, "Inner · Fact");
    click(&mut h, "Inner · Fact");
    wait(&mut h, "ENG-1  Project inner · Todo · Unassigned");
    assert!(h.query_by_label("Back to views").is_none());
    click(&mut h, "Back to projects");
    wait(&mut h, "Inner · Fact");
    click(&mut h, "Back to views");
    wait(&mut h, "Bugs · Fact");
}

#[test]
fn empty_and_failed_lists_say_so_and_retry() {
    let mut h = demo(Source::Views, Some("empty"));
    wait(
        &mut h,
        "No views found for this team. Choose All teams to see more.",
    );
    let mut h = demo(Source::Projects, Some("broken"));
    wait(&mut h, "Linear returned HTTP 500");
    h.state_mut().team = None;
    click(&mut h, "Retry");
    wait(&mut h, "Alpha · Fact");
}

#[test]
fn a_late_reply_for_another_team_is_dropped() {
    let (send, receive) = mpsc::channel::<()>();
    let mut h = demo(Source::Projects, None);
    h.state_mut().browser.page = None;
    h.state_mut().browser.pending = Some(Job::start(&h.ctx, move || {
        let _ = receive.recv();
        Ok(Rows {
            rows: vec![listed(Kind::Project, "Late")],
            next: None,
        })
    }));
    h.run_steps(2);
    h.get_by_label("Loading projects…");
    h.state_mut().browser.restart();
    send.send(()).unwrap();
    wait(&mut h, "Alpha · Fact");
    std::thread::sleep(Duration::from_millis(20));
    h.run_steps(3);
    assert!(h.query_by_label("Late · Fact").is_none());
}

#[test]
fn rows_carry_orcas_columns_and_refuse_archived_items() -> io::Result<()> {
    let mut data = json!({
        "id":"p1","name":"Launch","url":"https://linear.app/acme/project/launch","color":"#ff0000",
        "status":{"name":"Started"},"health":"onTrack","priorityLabel":"High","lead":null,
        "targetDate":"2026-12-16","issueCountHistory":[3.0,8.0],"scope":21.0,"progress":0.5,
        "labels":{"nodes":[{"name":"Mobile"},{"name":"Q4"}]}
    });
    let row = project(&data)?;
    assert_eq!(
        row.cells,
        [
            "Started",
            "onTrack",
            "High",
            "Unassigned",
            "Dec 16, 2026",
            "8"
        ]
    );
    assert_eq!(row.detail, "Mobile · Q4");
    assert_eq!(row.color, Some(Color32::RED));
    data["issueCountHistory"] = json!([]);
    data["scope"] = Value::Null;
    data["targetDate"] = Value::Null;
    assert_eq!(project(&data)?.cells[4..], ["None", "50%"]);
    assert!(project(&json!({"name":"No ID"})).is_err());

    let row = view(&json!({
        "id":"v1","name":"Bugs","modelName":"Issue","shared":true,"slugId":"a1b2",
        "creator":{"displayName":"Ada"},"organization":{"urlKey":"acme"}
    }))?;
    assert_eq!(row.kind, Kind::IssueView);
    assert_eq!(row.cells, ["Issue", "Shared", "Ada", "Unknown"]);
    assert_eq!(
        row.url.as_deref(),
        Some("https://linear.app/acme/view/a1b2")
    );

    assert!(present(Ok(json!({"nodes":[],"archivedAt":null})), "view").is_ok());
    let archived = present(Ok(json!({"archivedAt":"2026-12-01T00:00:00Z"})), "view");
    assert_eq!(
        archived.unwrap_err().to_string(),
        "This view was archived in Linear. Go back and refresh the list."
    );
    Ok(())
}
