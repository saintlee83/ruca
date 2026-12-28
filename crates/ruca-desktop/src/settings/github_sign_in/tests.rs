use super::*;
use crate::settings::Pane;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::github::push_create::{Repository, prepare};
use std::time::{Duration, Instant};

type Card = Harness<'static, (Choosing, Option<gh_sign_in::SignIn>)>;

fn card(store: &Store, found: Found, project: Option<&'static str>, workspace: bool) -> Card {
    let store = store.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(700., 420.))
        .build_ui_state(
            move |ui, (choosing, asked): &mut (Choosing, Option<_>)| {
                let sign_in = choosing.show(ui, &found, &store, project.map(Path::new), workspace);
                *asked = sign_in.or(asked.take());
            },
            Default::default(),
        );
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    h
}

fn found(store: &Store) -> io::Result<Found> {
    Ok(Found {
        used: Ok("GitHub CLI · alice".into()),
        logins: vec!["alice".into(), "bob".into()],
        sign_in: Some((vec!["gh".into()], vec![])),
        ..find(store, None)?
    })
}

fn combo(h: &mut Card, label: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, label)
        .click();
    h.run_steps(3);
}

#[test]
fn the_card_names_the_sign_in_and_an_account_is_chosen_for_all_projects() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    for (name, refs) in [
        ("work", serde_json::json!({"tokenEnv":"WORK"})),
        ("old", serde_json::json!({"tokenEnv":"OLD"})),
    ] {
        store.set_account(Service::Github, name, serde_json::from_value(refs)?)?;
    }
    let mut h = card(&store, found(&store)?, None, true);
    h.get_by_label("Uses GitHub CLI · alice");
    assert!(h.query_by_label("As for all projects").is_none());
    combo(&mut h, ALL);
    for choice in ["GitHub CLI · alice", "GitHub CLI · bob", "old · OLD"] {
        h.get_by_label(choice);
    }
    h.get_by_label("work · WORK").click();
    h.run_steps(3);
    let until = Instant::now() + Duration::from_secs(60);
    while !h.state_mut().0.poll() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Until the page has read it, the choice shown is the old one.
    let mut disabled = || {
        h.run_steps(2);
        let combo = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, ALL);
        let disabled = combo.accesskit_node().is_disabled();
        h.state_mut().0.read();
        disabled
    };
    assert_eq!([disabled(), disabled()], [true, false]);
    assert_eq!(h.state().0.error, None);
    let accounts = &store.accounts()?[&Service::Github];
    assert_eq!(accounts.selected.as_deref(), Some("work"));
    assert_eq!(
        find(&store, None)?.of_all,
        Choice::Account("work".to_owned())
    );
    h.get_by_label("Add a GitHub login").click();
    h.run_steps(2);
    assert!(h.state().1.is_some());
    Ok(())
}

#[test]
fn a_project_can_differ_and_a_missing_sign_in_says_how_to_get_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    let out = Found {
        used: Err("run gh auth login in a terminal".into()),
        ..found(&store)?
    };
    let mut h = card(&store, out, Some("/work/app"), false);
    h.get_by_label("Not signed in: run gh auth login in a terminal.");
    combo(&mut h, "Sign-in for app");
    h.get_by_label("GitHub CLI · bob");
    // It needs a terminal, and that a workspace.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Sign in to GitHub").click();
    h.run_steps(2);
    assert!(h.state().1.is_none());

    let missing = Found {
        sign_in: None,
        ..found(&store)?
    };
    let h = card(&store, missing, None, true);
    h.get_by_label("Install the GitHub CLI");
    assert!(h.query_by_label("Add a GitHub login").is_none());
    Ok(())
}

#[test]
fn a_chosen_account_that_fails_is_chosen_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    let refs = serde_json::from_value(serde_json::json!({"tokenEnv":"WORK"}))?;
    store.set_account(Service::Github, "work", refs)?;
    store.select_account_for(Service::Github, Some("work"), None)?;
    for fails in [false, true] {
        let used = if fails {
            Err("choose this login again".into())
        } else {
            Ok("work · WORK".into())
        };
        let found = Found {
            used,
            ..found(&store)?
        };
        let mut h = card(&store, found, None, true);
        combo(&mut h, ALL);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "work · WORK")
            .click();
        h.run_steps(2);
        assert_eq!(h.state().0.job.is_some(), fails);
    }
    Ok(())
}

#[test]
fn an_error_leads_to_the_card_and_the_card_to_a_terminal() -> io::Result<()> {
    let nobody = Repository {
        url: String::new(),
        token: None,
        fork: None,
    };
    let error = prepare(Path::new("nowhere"), &nobody).err().unwrap();
    let mut h = Harness::builder().build_ui_state(
        move |ui, asked: &mut bool| {
            crate::issues::read_error(ui, &error);
            *asked |= way_asked(ui.ctx());
        },
        false,
    );
    h.run_steps(2);
    h.get_by_label_contains("Sign in to GitHub to create a pull request");
    h.get_by_label("GitHub sign-in").click();
    h.run_steps(3);
    assert!(*h.state());

    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(OPEN), true));
    h.run_steps(3);
    assert!(h.state().page == Page::Settings && h.state().settings_pane == Pane::Integrations);
    // No program is started: the terminal looks for this one, which has ended.
    let ended = ruca_sessions::Uuid::new_v4();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), ended));
    let before = h.state().session_starts.len();
    let sign_in = (vec!["gh".into()], vec![]);
    h.state_mut().sign_in_to_github(&ctx, sign_in);
    assert!(h.state().page == Page::Workbench);
    assert_eq!(h.state().session_starts.len(), before + 1);
    Ok(())
}
