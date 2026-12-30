use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::ProjectKind;

fn binding() -> Binding {
    Binding {
        source: "SAMPLE_ACCOUNT_TOKEN".into(),
        target: "SERVICE_TOKEN".into(),
        ..Default::default()
    }
}

fn project(name: &str) -> Project {
    Project {
        path: PathBuf::from("/work").join(name),
        name: name.into(),
        kind: ProjectKind::Folder,
    }
}

#[test]
fn references_cannot_be_assignments_commands_or_launch_overrides() {
    for text in [
        "",
        "RUCA_HOME",
        "ORCA_FOO",
        "7API_TOKEN",
        "TOKEN=abc",
        "TOKEN\nFOO",
        "bash -c",
        "$TOKEN",
        "lowercase",
        "../.env",
        "A\u{200b}TOKEN",
    ] {
        let bad = Binding {
            source: text.into(),
            ..binding()
        };
        assert!(!bad.valid(), "{text:?}");
    }
    for text in [
        "PATH",
        "LD_PRELOAD",
        "DYLD_FOO_KEY",
        "SHELL",
        "GIT_SSH_COMMAND",
        "NODE_OPTIONS",
        "PROMPT_COMMAND",
        "RUCA_ACCESS_TOKEN",
        "PYTHONPATH",
        "BASH_ENV",
    ] {
        let bad = Binding {
            target: text.into(),
            ..binding()
        };
        assert!(!bad.valid(), "{text:?}");
    }
    assert!(!name(&format!("AKIA{}", "0".repeat(16))));
    assert!(!valid(&[binding(), binding()]));
    let build = Binding {
        stage: Stage::Build,
        ..binding()
    };
    let runtime = Binding {
        stage: Stage::Runtime,
        ..binding()
    };
    assert!(valid(&[build.clone(), runtime]));
    assert!(!valid(&[build, binding()]));
    let mut data = serde_json::to_value(binding()).unwrap();
    data["value"] = "literal".into();
    assert!(serde_json::from_value::<Binding>(data).is_err());
}

#[test]
fn one_group_shares_names_without_granting_access_to_another_project_or_stage() {
    let a = project("app");
    let b = project("tools");
    let c = project("other");
    let g = Group {
        id: "one".into(),
        name: "Work".into(),
        projects: vec![a.path.clone(), b.path.clone()],
        parent_group_id: None,
        parent_path: None,
        is_collapsed: false,
        tab_order: 0.,
        color: None,
        hook_settings: None,
        created_from: Default::default(),
        created_at: 0,
        updated_at: 0,
        root_project_order: None,
    };
    let groups = [g];
    let destination = |p: &Project| Destination::new(p, &groups, Some(&p.path));
    let a = destination(&a);
    let b = destination(&b);
    let c = destination(&c);
    let build = Binding {
        stage: Stage::Build,
        ..binding()
    };
    let own = Binding {
        target: "LOCAL_TOKEN".into(),
        ..binding()
    };
    let saved = References::from([
        (a.scopes()[1].0.clone(), vec![build]),
        (a.scopes()[0].0.clone(), vec![own]),
    ]);
    assert_eq!(a.rows(&saved).len(), 2);
    assert_eq!(b.rows(&saved).len(), 1);
    assert!(c.rows(&saved).is_empty());
    let review = |target: &Destination, stage| Grant::review(target, stage, &target.rows(&saved));
    assert_eq!(review(&a, Stage::Runtime).unwrap().rows.len(), 1);
    assert!(review(&b, Stage::Runtime).is_none());
    assert!(review(&a, Stage::Build) != review(&b, Stage::Build));
    assert!(review(&c, Stage::Build).is_none());
}

#[test]
fn missing_required_variables_abort_before_spawn_and_values_are_never_persisted() -> io::Result<()>
{
    let mut rows = [
        binding(),
        Binding {
            target: "SERVICE_KEY".into(),
            source: "LOCAL_KEY".into(),
            ..binding()
        },
    ];
    let fake =
        |name: &str| (name == "SAMPLE_ACCOUNT_TOKEN").then(|| OsString::from("sample fixture"));
    let err = resolve::<()>(&rows, fake, |_| panic!("should not start")).unwrap_err();
    assert!(!err.to_string().contains("sample fixture"));
    assert!(err.to_string().contains("LOCAL_KEY"));
    for bad in ["extra\nline".into(), "x".repeat(16 * 1024 + 1)] {
        assert!(
            resolve::<()>(
                &rows[..1],
                |_| Some(bad.clone().into()),
                |_| panic!("invalid value started")
            )
            .is_err()
        );
    }
    rows[1].required = false;
    resolve(&rows, fake, |vars| {
        assert_eq!(
            vars,
            &[(
                OsString::from("SERVICE_TOKEN"),
                OsString::from("sample fixture")
            )]
        );
        Ok(())
    })?;
    let mut settings = Settings::default();
    settings
        .project_variables
        .insert("group:sample".to_string(), rows.to_vec());
    let json = serde_json::to_string(&settings)?;
    assert!(!json.contains("sample fixture"));
    let loaded: Settings = serde_json::from_str(&json)?;
    assert!(loaded.project_variables == settings.project_variables);
    Ok(())
}

#[test]
fn only_an_explicit_click_approves_one_local_destination() {
    #[derive(Default)]
    struct State {
        editor: Editor,
        settings: Settings,
        grant: Option<Grant>,
    }
    let project = project("app");
    let mut initial = State::default();
    initial.settings.project_variables.insert(
        Destination::new(&project, &[], Some(&project.path)).scopes()[0]
            .0
            .clone(),
        vec![binding()],
    );
    let mut h = Harness::builder()
        .with_size(egui::vec2(760., 640.))
        .build_ui_state(
            move |ui, s: &mut State| {
                if let Some(grant) =
                    s.editor
                        .show(ui, &mut s.settings, &project, &[], Some(&project.path))
                {
                    s.grant = Some(grant);
                }
            },
            initial,
        );
    h.run_steps(3);
    h.get_by_label("Review terminal access…").click();
    h.run_steps(4);
    h.get_by_label("Share with one local terminal?");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().grant.is_none());
    h.get_by_label("Review terminal access…").click();
    h.run_steps(4);
    h.get_by_label("Start terminal").click();
    h.run_steps(3);
    let grant = h.state().grant.as_ref().unwrap();
    assert_eq!(grant.workspace, PathBuf::from("/work/app"));
    assert!(grant.rows == vec![binding()]);
    h.get_by_label("Remove reference…").click();
    h.run_steps(4);
    h.get_by_label("Remove reference").click();
    h.run_steps(3);
    assert!(h.state().settings.project_variables.is_empty());
}
