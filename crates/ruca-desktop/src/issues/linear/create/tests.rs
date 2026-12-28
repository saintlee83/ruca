use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;

const VIEWER: &str = "00000000-0000-4000-8000-000000000001";
const ORG: &str = "00000000-0000-4000-8000-000000000002";
const TEAM: &str = "00000000-0000-4000-8000-000000000003";
const SECOND: &str = "00000000-0000-4000-8000-000000000004";

fn owner() -> Owner {
    Owner::read(&json!({"accountName":"work","id":VIEWER,"organization":{"id":ORG}})).unwrap()
}

fn directory() -> Directory {
    Directory {
        owner: owner(),
        label: "work · Lee · Orbit".to_owned(),
        teams: vec![
            Team {
                id: TEAM.into(),
                name: "ENG · Engineering".into(),
            },
            Team {
                id: SECOND.into(),
                name: "DOC · Documentation".into(),
            },
        ],
        next: None,
    }
}

fn form(kind: Kind) -> Dialog {
    let mut dialog = Dialog::new(Draft::new(kind, Some(TEAM)));
    dialog.accept(directory()).unwrap();
    dialog.draft.title = "Prepare demo".into();
    dialog
}

#[test]
fn a_changed_account_viewer_or_organization_cannot_receive_the_draft() {
    let mut dialog = form(Kind::Issue);
    for current in [
        Owner {
            account: Some("personal".into()),
            ..owner()
        },
        Owner {
            viewer: SECOND.into(),
            ..owner()
        },
        Owner {
            organization: SECOND.into(),
            ..owner()
        },
    ] {
        let err = dialog
            .draft
            .send(&current, |_, _| panic!("unexpected write"))
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            dialog
                .accept(Directory {
                    owner: current,
                    ..directory()
                })
                .is_err()
        );
    }
    assert_eq!(dialog.draft.title, "Prepare demo");
    let result = dialog
        .draft
        .send(&owner(), |team, id| {
            assert_eq!(team, TEAM);
            assert_eq!(id, dialog.draft.id.to_string());
            Ok(json!({"id":id,"identifier":"ENG-9","url":"file:///tmp/bad"}))
        })
        .unwrap();
    assert_eq!(result.label, "ENG-9");
    assert!(result.url.is_none());
}

#[test]
fn only_an_available_team_and_valid_fields_enable_creation() {
    let mut dialog = form(Kind::Issue);
    assert!(dialog.can_submit());
    dialog.draft.team = Some("missing".into());
    assert!(!dialog.can_submit());
    dialog.draft.team = Some(TEAM.into());
    dialog.draft.title = "   ".into();
    assert!(!dialog.can_submit());
    dialog.draft.title = "한".repeat(342);
    assert!(!dialog.can_submit());
    dialog.draft.title = " Plan ".into();
    dialog.draft.due = "2027-02-29".into();
    assert!(!dialog.can_submit());
    dialog.draft.due = "2028-02-29".into();
    dialog.draft.assign_me = true;
    dialog.draft.priority = Some(1);
    assert!(dialog.can_submit());
    let fields = dialog.draft.issue_fields(&owner());
    assert_eq!(fields.title, Some("Plan".into()));
    assert_eq!(fields.priority, Some(1));
    assert_eq!(fields.assignee, Some(Some(VIEWER.into())));
    assert_eq!(fields.due_date, Some(Some("2028-02-29".into())));
    dialog.draft.description = "x".repeat(65_537);
    assert!(!dialog.can_submit());
}

#[test]
fn a_kept_draft_is_bound_to_its_account_and_team_across_directory_pages() {
    let mut dialog = Dialog::new(Draft::new(Kind::Issue, Some(SECOND)));
    dialog.draft.title = "Demo".into();
    let mut first = directory();
    first.teams.pop();
    first.next = Some("more".into());
    dialog.accept(first).unwrap();
    assert!(!dialog.can_submit());
    dialog.accept(directory()).unwrap();
    assert_eq!(dialog.directory.as_ref().unwrap().teams.len(), 2);
    assert!(dialog.can_submit());
    let mut create = Creation {
        dialog: Some(Box::new(dialog)),
        ..Default::default()
    };
    create.close(false);
    create.open(Kind::Issue, Some(TEAM));
    let reopened = create.dialog.as_mut().unwrap();
    assert_eq!(reopened.draft.team.as_deref(), Some(SECOND));
    assert!(
        reopened
            .accept(Directory {
                owner: Owner {
                    organization: TEAM.into(),
                    ..owner()
                },
                ..directory()
            })
            .is_err()
    );
    assert!(!reopened.can_submit());
    assert!(reopened.directory.is_none());
}

#[test]
fn a_pending_or_completed_write_cannot_be_submitted_twice() {
    let ctx = egui::Context::default();
    let mut create = Creation {
        dialog: Some(Box::new(form(Kind::Issue))),
        ..Default::default()
    };
    let dialog = create.dialog.as_mut().unwrap();
    dialog.start(|_| {
        Job::start(&ctx, || {
            Ok(Receipt {
                label: "ENG-9".into(),
                url: None,
            })
        })
    });
    dialog.start(|_| panic!("duplicate request"));
    create.close(true);
    let dialog = create
        .dialog
        .as_mut()
        .expect("a pending write cannot be dismissed");
    for _ in 0..100 {
        if dialog.poll() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(dialog.created.is_some());
    assert!(!dialog.poll(), "refresh the list only once");
    dialog.start(|_| panic!("a confirmed write must stay confirmed"));
    create.close(false);
    assert!(create.issue.is_none());
}

#[derive(Default)]
struct Fixture {
    form: Creation,
    sent: Vec<Draft>,
    fail: bool,
    opened: Option<String>,
    refreshed: usize,
}

fn fixture() -> Harness<'static, Fixture> {
    let mut h=Harness::builder().with_size(egui::vec2(900.0,700.0))
        .build_ui_state(|ui, demo:&mut Fixture| {
            demo.form.toolbar(ui,None);
            if let Some(dialog)=&mut demo.form.dialog && dialog.directory.is_none() {
                dialog.accept(directory()).unwrap();
            }
            let ctx=ui.ctx();
            let (refresh,link)=demo.form.render(ctx,Path::new("unused"),|draft|{
                demo.sent.push(draft.clone());
                let fail=demo.fail;
                Job::start(ctx,move||{
                    if fail { return Err(io::Error::other("Inconclusive response")); }
                    draft.send(&owner(),|_,id| Ok(json!({"id":id,"identifier":"ENG-9","name":"Launch","url":"https://linear.app/acme/issue/ENG-9"})))
                })
            });
            demo.refreshed+=usize::from(refresh == Some(Kind::Issue));
            if link.is_some() {demo.opened=link;}
        },Fixture::default());
    crate::configure_style(&h.ctx);
    h.run_steps(2);
    h
}

fn click(h: &mut Harness<'_, Fixture>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn wait(h: &mut Harness<'_, Fixture>, label: &str) {
    for _ in 0..12_000 {
        h.run_steps(2);
        if h.query_by_label(label).is_some() {
            // A receipt replaces the form and an error changes its height. Let the
            // modal recenter before the next click reads its target coordinates.
            h.run_steps(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("missing {label}");
}

fn open(h: &mut Harness<'_, Fixture>, kind: Kind) {
    click(h, "New Linear item");
    click(h, kind.heading());
    h.get_by_label(kind.heading());
    h.get_by_label("work · Lee · Orbit");
}

#[test]
fn explicit_issue_submission_keeps_a_failed_draft_and_reuses_its_id() {
    let mut h = fixture();
    h.state_mut().fail = true;
    open(&mut h, Kind::Issue);
    h.input_mut()
        .events
        .push(egui::Event::Text("Fix layout".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().sent.is_empty());
    click(&mut h, "Select team");
    click(&mut h, "ENG · Engineering");
    click(&mut h, "Assign to me");
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Issue title")
        .click();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().sent.is_empty(),
        "a valid title alone must not submit"
    );
    assert_eq!(crate::focus::tests::nameless(&h), [""; 0]);
    click(&mut h, "Create issue");
    wait(&mut h, "Inconclusive response");
    assert_eq!(h.state().sent.len(), 1);
    let id = h.state().sent[0].id;
    click(&mut h, "Keep draft");
    assert!(h.state().form.dialog.is_none());
    open(&mut h, Kind::Issue);
    let draft = &h.state().form.dialog.as_ref().unwrap().draft;
    assert_eq!(draft.id, id);
    assert_eq!(draft.team.as_deref(), Some(TEAM));
    assert_eq!(draft.title, "Fix layout");
    assert!(draft.assign_me);
    h.state_mut().fail = false;
    click(&mut h, "Create issue");
    wait(&mut h, "Issue created");
    assert_eq!(h.state().sent.len(), 2);
    assert_eq!(h.state().sent[1].id, id);
    assert_eq!(h.state().refreshed, 1);
    assert!(h.state().opened.is_none());
    click(&mut h, "Open in Linear");
    assert_eq!(
        h.state().opened.as_deref(),
        Some("https://linear.app/acme/issue/ENG-9")
    );
    assert!(h.state().form.dialog.is_none());
}

#[test]
fn the_project_dialog_has_its_own_team_and_never_runs_an_issue_action() {
    let mut h = fixture();
    open(&mut h, Kind::Project);
    assert!(h.query_by_label("Assign to me").is_none());
    h.input_mut()
        .events
        .push(egui::Event::Text("Launch".into()));
    h.run_steps(2);
    click(&mut h, "Select team");
    click(&mut h, "DOC · Documentation");
    click(&mut h, "Create project");
    wait(&mut h, "Project created");
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].kind, Kind::Project);
    assert_eq!(h.state().sent[0].team.as_deref(), Some(SECOND));
    assert_eq!(h.state().refreshed, 0);
    click(&mut h, "Done");
    assert!(h.state().form.dialog.is_none());
    assert!(h.state().form.project.is_none());
}
