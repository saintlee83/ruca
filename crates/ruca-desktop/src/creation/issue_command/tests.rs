use super::*;
use crate::{
    Form,
    creation::{Opening, Target, tests::fixture},
    issues::{Start, workspaces::Task},
};
use ruca_sessions::State;
use ruca_workspace::lineage::Checkout;
use std::{
    fs, io,
    time::{Duration, Instant},
};

const ISSUE: &str = "https://github.com/acme/app/issues/42";

fn linked(url: &str) -> Task {
    Task {
        url: url.to_owned(),
        review: None,
    }
}

fn source(url: &str, script: &str) -> Source {
    Source {
        task: Some(linked(url)),
        issue_command: Some(SetupChoice {
            script: script.to_owned(),
            source: "orca.yaml",
            run: true,
            trust: false,
            wait: false,
            seen: false,
        }),
        ..Source::default()
    }
}

#[test]
fn only_a_plain_address_and_a_number_go_into_the_command() {
    let template = "echo 'Complete {{artifact_url}}' \"{{issue}}\" {{other}}";
    let command = source(&format!("{ISSUE}?q=$(id)#x`id`"), template);
    assert_eq!(
        command.issue_line().as_deref(),
        Some("echo 'Complete https://github.com/acme/app/issues/42' \"42\" {{other}}")
    );
    let gitlab = source("https://gitlab.example/a/b/-/issues/7", "{{artifact_url}}");
    let address = "https://gitlab.example/a/b/-/issues/7";
    assert_eq!(gitlab.issue_line().as_deref(), Some(address));
    // Whatever the template has around it: a quote, a substitution, an option of another line.
    for part in [
        "a'b", "$(id)", "a;id", "a&id", "a|id", "a*b", "a!b", "a~b", "a%0Ab", "a(b)",
    ] {
        let url = format!("https://github.com/acme/{part}/issues/42");
        assert!(
            Reference::parse(&url).is_ok(),
            "{part} is one that can come here"
        );
        assert_eq!(source(&url, template).issue_line(), None, "{part}");
        // Its number still is one.
        let number = source(&url, "echo {{issue}}").issue_line();
        assert_eq!(number.as_deref(), Some("echo 42"));
    }
}

#[test]
fn an_address_the_command_cannot_take_does_not_end_the_trust_in_it() {
    let mut odd = source(
        "https://github.com/acme/$(id)/issues/42",
        "{{artifact_url}}",
    );
    let choice = odd.issue_command.as_mut().unwrap();
    choice.trust = true;
    let ctx = egui::Context::default();
    crate::configure_style(&ctx);
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| odd.issue_rows(ui));
    });
    assert_eq!(odd.issue_line(), None);
    let choice = odd.issue_choice().unwrap();
    assert!(choice.run && choice.trust);
}

#[test]
fn the_command_is_for_an_issue_that_is_linked_and_only_once_agreed_to() {
    let mut chosen = source(ISSUE, "run");
    assert!(chosen.issue_choice().is_some());
    chosen.skip_link = true;
    assert!(chosen.issue_choice().is_none() && chosen.issue_line().is_none());
    for url in [
        "https://github.com/acme/app/pull/42",
        "https://gitlab.com/acme/app/-/merge_requests/3",
        "https://linear.app/acme/issue/AB-1/title",
        "not an address",
    ] {
        let mut other = source(url, "run");
        assert!(
            other.issue_choice().is_none() && other.issue_line().is_none(),
            "{url}"
        );
    }
    let mut unasked = source(ISSUE, "run");
    unasked.issue_command.as_mut().unwrap().run = false;
    assert_eq!(unasked.issue_line(), None);
}

/// From the dialog for a project whose repository brings the command, to its own terminal.
#[test]
fn a_repository_s_command_waits_for_consent_and_never_sees_the_issue_s_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let ctx = egui::Context::default();
    let command = "printf '<%s>' '{{artifact_url}}' \"$PWD\" \"$ORCA_WORKTREE_PATH\"";
    let yaml = |command: &str| {
        let text = format!("issueCommand: |\n  {command}\n");
        fs::write(project.path.join("orca.yaml"), text)
    };
    yaml(command)?;
    let ran = temp.path().join("ran");
    let title = format!("'; touch '{0}'; $(touch '{0}')", ran.display());
    let open = |app: &mut crate::Desktop| {
        app.open_worktree_form_with_shell(Some(project.clone()), true);
        let Some(Form::Worktree {
            mut source,
            mut setup,
            ..
        }) = app.form.take()
        else {
            panic!("no form")
        };
        let start = Start {
            task: Some(linked(ISSUE)),
            branch: "issue-42".into(),
            prompt: title.clone(),
        };
        let (_, prompt) = source.use_task(&ctx, start, &mut setup);
        assert_eq!(prompt, title);
        source
    };
    let mut source = open(&mut app);
    let choice = source.issue_choice().expect("it is offered");
    assert_eq!(
        (choice.run, choice.trust, choice.source),
        (false, false, "orca.yaml")
    );
    assert_eq!(choice.script, command);
    choice.run = true;

    let workspace = app.store.create_worktree(&project, "issue-42", None)?;
    let path = workspace.path.clone();
    let (mut opening, argv, title) = Opening::prepare(None, None, None, vec!["true".into()]);
    opening.issue = source.issue_line();
    let target = Target {
        project: project.clone(),
        checkout: Some(Checkout::read(&project.path, &path)?),
        workspace,
        store: app.store.clone(),
    };
    opening.launch(&mut app, &ctx, target, argv, title);
    assert_eq!(
        app.session_starts[0].title.as_deref(),
        Some("Issue command")
    );
    let deadline = Instant::now() + Duration::from_secs(90);
    let ended = loop {
        let mut rows = app.sessions.list()?;
        rows.retain(|row| row.cwd == path && row.state == State::Exited);
        if rows.len() == 2 {
            break rows;
        }
        assert!(Instant::now() < deadline, "{:?}", app.sessions.list()?);
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut printed = String::new();
    for row in ended {
        let transcript = app.sessions.open(row.id)?.transcript()?;
        printed += &ruca_sessions::plain_transcript(&transcript);
    }
    let path = path.display();
    assert_eq!(printed, format!("<{ISSUE}><{path}><{path}>"));
    assert!(!ran.exists());

    // What was trusted runs without being asked about, until the repository changes it.
    let key = project.path.to_string_lossy().into_owned();
    app.settings.issue_commands.insert(key, command.to_owned());
    assert!(open(&mut app).issue_choice().unwrap().run);
    yaml("echo other")?;
    assert!(!open(&mut app).issue_choice().unwrap().run);
    // This computer's own command comes first, and is asked about too: a paired device can set it.
    let store = app.store.clone();
    store.set_issue_command(&project.path, Some("echo own".into()))?;
    let mut own = open(&mut app);
    let own = own.issue_choice().unwrap();
    assert_eq!(
        (&*own.script, own.source, own.run),
        ("echo own", "local settings", false)
    );
    // Also where the repository's file cannot be read.
    fs::write(project.path.join("orca.yaml"), "scripts: [")?;
    assert_eq!(open(&mut app).issue_choice().unwrap().script, "echo own");
    Ok(())
}
