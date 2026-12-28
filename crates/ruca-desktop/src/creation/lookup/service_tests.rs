use crate::{
    Desktop, Form,
    controls::spoken::tests::heard,
    creation::tests::{fixture, preview},
    egui,
    issues::{
        Source, Start,
        pick::{Hit, Next, Reader},
        workspaces::Task,
    },
};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    io,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn hit(key: &str) -> Hit {
    Hit {
        label: format!("{key} Fix layout"),
        detail: "Started · Ada".into(),
        next: Next::Read(key.to_owned()),
    }
}

fn start(source: Source, _: &Path, id: &str) -> io::Result<Start> {
    Ok(Start {
        task: Some(Task {
            url: format!("https://linear.app/acme/issue/{id}"),
            review: None,
        }),
        branch: id.to_ascii_lowercase(),
        prompt: format!("Work on {} issue {id}\u{200B}", source.name()),
    })
}

fn open(root: &Path, reader: Reader) -> io::Result<Harness<'static, Desktop>> {
    let mut app = fixture(root)?;
    app.open_worktree_form();
    app.creation_lookup.finder.reader = reader;
    let mut h = preview(app);
    click(&mut h, "Choose task…");
    Ok(h)
}

/// `click()` can miss a button in a row inside a Modal.
fn click(h: &mut Harness<'_, Desktop>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn wait(h: &mut Harness<'_, Desktop>, label: &str) {
    for _ in 0..12_000 {
        h.run_steps(1);
        if h.query_by_label(label).is_some() {
            // The list grows the dialog: let it settle before a click.
            h.run_steps(3);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    h.get_by_label(label);
}

fn search(h: &mut Harness<'_, Desktop>, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn form(h: &mut Harness<'_, Desktop>) -> (String, String, String) {
    let Some(Form::Worktree {
        name,
        branch,
        prompt,
        ..
    }) = &h.state().form
    else {
        panic!("missing form")
    };
    (name.clone(), branch.clone(), prompt.clone())
}

#[test]
fn a_service_is_read_only_once_chosen_and_an_item_replaces_the_form_only_on_use() -> io::Result<()>
{
    static ASKED: Mutex<Vec<(Source, String)>> = Mutex::new(Vec::new());
    let tmp = tempfile::tempdir()?;
    let mut h = open(
        tmp.path(),
        Reader {
            find: |source, _, _, query| {
                ASKED.lock().unwrap().push((source, query.to_owned()));
                Ok(vec![hit("ENG-7")])
            },
            start,
        },
    )?;
    if let Some(Form::Worktree {
        name,
        branch,
        prompt,
        ..
    }) = &mut h.state_mut().form
    {
        (*name, *branch, *prompt) = ("My name".into(), "mine".into(), "My prompt".into());
    }
    // GitHub waits for Load, and Jira for text.
    click(&mut h, "Jira");
    h.get_by_label("Start typing to search Jira issues, or paste an issue URL.");
    assert!(ASKED.lock().unwrap().is_empty());
    click(&mut h, "Linear");
    wait(&mut h, "ENG-7 Fix layout");
    assert_eq!(*ASKED.lock().unwrap(), [(Source::Linear, String::new())]);
    click(&mut h, "ENG-7 Fix layout");
    wait(&mut h, "Use task");
    let typed = ("My name".into(), "mine".into(), "My prompt".into());
    assert_eq!(form(&mut h), typed);
    click(&mut h, "Use task");
    let Some(Form::Worktree {
        name,
        branch,
        prompt,
        source,
        from_issue,
        full_access,
        ..
    }) = &h.state().form
    else {
        panic!("missing form")
    };
    assert_eq!((name.as_str(), branch.as_str()), ("My name", "eng-7"));
    assert_eq!(prompt, "Work on Linear issue ENG-7");
    assert!(source.task.is_some() && *from_issue && !*full_access);
    assert!(h.state().creation.is_none() && !h.state().creation_lookup.active);
    Ok(())
}

#[test]
fn a_jira_key_names_the_workspace_until_another_item_or_the_user_does() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = open(
        tmp.path(),
        Reader {
            find: |_, _, _, query| Ok(vec![hit(query)]),
            start,
        },
    )?;
    let pick = |h: &mut Harness<'_, Desktop>, service: &str, key: &str| {
        if !h.state().creation_lookup.active {
            click(h, "Choose task…");
        }
        click(h, service);
        search(h, key);
        let label = format!("{key} Fix layout");
        wait(h, &label);
        click(h, &label);
        wait(h, "Use task");
        click(h, "Use task");
        let (name, branch, _) = form(h);
        (name, branch)
    };
    let both = |s: &str| (s.to_owned(), s.to_owned());
    assert_eq!(pick(&mut h, "Jira", "DEV-1"), both("dev-1"));
    h.state_mut().settings.jira_uppercase_key = true;
    assert_eq!(pick(&mut h, "Jira", "DEV-2"), both("DEV-2"));
    assert_eq!(
        pick(&mut h, "Linear", "ENG-3"),
        (String::new(), "eng-3".into())
    );
    if let Some(Form::Worktree { name, .. }) = &mut h.state_mut().form {
        *name = "Typed".into();
    }
    assert_eq!(
        pick(&mut h, "Jira", "DEV-4"),
        ("Typed".into(), "DEV-4".into())
    );
    Ok(())
}

#[test]
fn a_late_answer_is_dropped_after_the_source_or_the_search_changes() -> io::Result<()> {
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static ANSWERED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn hold(what: &str) {
        while !RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        ANSWERED.lock().unwrap().push(what.to_owned());
    }
    fn answered(h: &mut Harness<'_, Desktop>, what: &str) {
        RELEASE.store(true, Ordering::SeqCst);
        while !ANSWERED.lock().unwrap().iter().any(|w| w == what) {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(4);
        RELEASE.store(false, Ordering::SeqCst);
    }
    let tmp = tempfile::tempdir()?;
    let mut h = open(
        tmp.path(),
        Reader {
            find: |source, _, _, query| {
                if source == Source::Linear {
                    hold("list");
                    return Ok(vec![hit("LATE-1")]);
                }
                Ok(vec![hit(&format!("NOW-{}", query.len()))])
            },
            start: |source, path, id| {
                hold("issue");
                start(source, path, id)
            },
        },
    )?;
    click(&mut h, "Linear");
    click(&mut h, "GitLab");
    wait(&mut h, "NOW-0 Fix layout");
    answered(&mut h, "list");
    assert!(h.query_by_label("LATE-1 Fix layout").is_none());
    click(&mut h, "NOW-0 Fix layout");
    assert!(h.state().creation_lookup.pending.is_some());
    click(&mut h, "Search GitLab MRs and issues");
    search(&mut h, "x");
    wait(&mut h, "NOW-1 Fix layout");
    answered(&mut h, "issue");
    assert!(h.query_by_label("Use task").is_none());
    assert!(h.state().creation_lookup.preview.is_none());
    // Another project's draft starts without this one's search.
    let mut other = h.state().project.clone().unwrap();
    other.path = tmp.path().join("other");
    if let Some(Form::Worktree { project, .. }) = &mut h.state_mut().form {
        *project = other;
    }
    h.run_steps(3);
    assert!(!h.state().creation_lookup.active);
    Ok(())
}

#[test]
fn a_source_without_an_account_says_how_to_set_it_up() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = open(
        tmp.path(),
        Reader {
            find: |_, _, _, _| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Set LINEAR_API_KEY for this account",
                ))
            },
            start,
        },
    )?;
    click(&mut h, "Linear");
    wait(&mut h, "Set LINEAR_API_KEY for this account");
    h.get_by_label("Settings › Integrations shows what Linear needs.");
    h.get_by_label("Retry");
    click(&mut h, "GitLab");
    wait(&mut h, "Retry");
    assert!(
        h.query_by_label_contains("configure a GitLab account or GITLAB_TOKEN")
            .is_some()
    );
    Ok(())
}

#[test]
fn a_search_that_takes_a_while_is_said_with_what_it_found() -> io::Result<()> {
    static RELEASE: AtomicBool = AtomicBool::new(false);
    fn hold() {
        while !RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let tmp = tempfile::tempdir()?;
    let mut h = open(
        tmp.path(),
        Reader {
            find: |_, _, _, _| {
                hold();
                Ok(vec![hit("ENG-7"), hit("ENG-8")])
            },
            start: |source, path, id| {
                hold();
                start(source, path, id)
            },
        },
    )?;
    let mut said = |label: &str| {
        RELEASE.store(false, Ordering::SeqCst);
        let pos = h.get_by_label(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        let mut said = heard(&mut h, 1);
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            said.extend(heard(&mut h, 1));
        }
        said.extend(heard(&mut h, 12));
        RELEASE.store(true, Ordering::SeqCst);
        let until = std::time::Instant::now() + Duration::from_secs(90);
        while said.len() < 2 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
            said.extend(heard(&mut h, 1));
        }
        said.extend(heard(&mut h, 12));
        said
    };
    assert_eq!(said("Linear"), ["Searching Linear", "2 items found"]);
    let item = said("ENG-7 Fix layout");
    assert_eq!(item.len(), 2, "{item:?}");
    assert_eq!(item[0], "Loading the item");
    assert!(item[1].starts_with("Loaded ENG-7"), "{item:?}");
    Ok(())
}
