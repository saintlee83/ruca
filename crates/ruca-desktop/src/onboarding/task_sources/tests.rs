use super::*;
use crate::{
    Desktop,
    onboarding::{GitHub, Onboarding},
};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

#[test]
fn linear_setup_matches_account_precedence_without_exposing_names_or_values() -> io::Result<()> {
    let mut selection: Accounts = serde_json::from_str(
        r#"{
        "selected":"primary","allWorkspaces":true,
        "names":{"primary":{"tokenEnv":"PRIMARY_REF"},"local":{"tokenEnv":"TEAM_REF"}},
        "repositories":{"project":"local"}
    }"#,
    )?;
    let project = Path::new("project");
    let global = |key: &str| matches!(key, "PRIMARY_REF" | "LINEAR_API_KEY");
    assert_eq!(
        configuration(None, Some(project), global),
        Status::Available(Scope::Environment)
    );
    assert_eq!(
        configuration(Some(&selection), None, global),
        Status::Available(Scope::Profile)
    );
    let missing = configuration(Some(&selection), Some(project), global);
    assert_eq!(missing, Status::Missing(Scope::Repository));
    assert!(!missing.label().contains("TEAM_REF"));
    assert!(!missing.label().contains("local"));
    let status = configuration(Some(&selection), Some(project), |key| key == "TEAM_REF");
    assert_eq!(status, Status::Available(Scope::Repository));
    selection.names.remove("local");
    assert_eq!(
        configuration(Some(&selection), Some(project), global),
        Status::Unreadable
    );
    Ok(())
}

#[test]
fn linear_setup_does_not_accept_a_malformed_environment_reference() -> io::Result<()> {
    let mut selection: Accounts = serde_json::from_str(
        r#"{
        "selected":"example", "names":{"example":{"tokenEnv":"TEAM_REF"}}
    }"#,
    )?;
    for bad in ["", "X=Y", "bad\0key"] {
        selection.names.get_mut("example").unwrap().token_env = bad.into();
        assert_eq!(
            configuration(Some(&selection), None, |_| panic!(
                "invalid reference reached lookup"
            )),
            Status::Unreadable
        );
    }
    Ok(())
}

#[test]
fn linear_setup_and_github_cli_share_an_optional_step_without_network_or_token_entry()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("profile")))?;
    app.onboarding = Some(Onboarding {
        step: 3,
        github: Some(GitHub::NotInstalled),
        linear: LinearSetup {
            status: Some(Status::Missing(Scope::Environment)),
            ..Default::default()
        },
        ..Onboarding::new()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(760., 480.))
        .build_state(|ctx, app: &mut Desktop| app.onboarding_dialog(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(5);
    h.get_by_label("GitHub CLI");
    h.get_by_label("Install gh");
    h.get_by_label("Setup available");
    h.get_by_label("Set up Linear").click();
    h.run_steps(5);
    h.get_by_label_contains("Set LINEAR_API_KEY");
    assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_none());
    let button = h.get_by_label("Continue");
    assert!(h.ctx.screen_rect().contains_rect(button.rect()));
    button.click();
    h.run_steps(4);
    h.get_by_label("Set up notifications");
    h.get_by_label("Back").click();
    h.run_steps(4);
    h.get_by_label("Hide Linear setup");
    h.get_by_label("Set up later").click();
    h.run_steps(2);
    assert!(h.state().settings.onboarded && h.state().onboarding.is_none());
    assert!(h.state().store.accounts()?.is_empty());
    Ok(())
}

#[test]
fn linear_setup_rechecks_the_selected_binding_without_displaying_its_name() -> io::Result<()> {
    use ruca_workspace::accounts::References;
    let tmp = tempfile::tempdir()?;
    let store = Store::new(tmp.path().join("profile"));
    let key = format!("TEST_ONLY_{}", ruca_sessions::Uuid::new_v4().simple());
    let refs: References = serde_json::from_value(serde_json::json!({"tokenEnv":key}))?;
    store.set_account(Service::Linear, "private-nickname", refs)?;
    store.select_account(Service::Linear, Some("private-nickname"))?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(430., 480.))
        .build_state(
            move |ctx, setup: &mut LinearSetup| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    setup.show(ui, &store, None);
                });
            },
            LinearSetup {
                status: Some(Status::Available(Scope::Environment)),
                ..Default::default()
            },
        );
    h.run_steps(3);
    h.get_by_label("Re-check Linear").click();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        h.run_steps(2);
        if h.query_by_label("Profile key missing").is_some() {
            break;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    h.get_by_label("Set up Linear").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains(&key).is_none());
    assert!(h.query_by_label_contains("private-nickname").is_none());
    h.get_by_label_contains("selected account takes priority");
    Ok(())
}
