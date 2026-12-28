use super::*;
use crate::{
    configure_style,
    issues::{
        Source, Start,
        pick::{Hit, Next, Reader},
        workspaces::Task,
    },
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::references::Edit;
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

const FIRST: &str = "https://linear.app/team/issue/ENG-1";
const SECOND: &str = "https://linear.app/team/issue/ENG-2";
const GITLAB: &str = "https://gitlab.com/team/app/-/issues/3";

fn git(path: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A window on a repository without a remote, and its worktree `topic` with two links.
fn window(root: &Path) -> io::Result<(Window, Workspace)> {
    let repo = root.join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
    let store = Store::new(root.join("state"));
    let project = store.add(&repo)?;
    let topic = store.create_worktree(&project, "topic", Some(&root.join("topic")))?;
    store.update_reference(&project, &topic, FIRST, Edit::Select)?;
    store.update_reference(&project, &topic, GITLAB, Edit::Attach)?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 1000.0))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
    configure_style(&h.ctx);
    wait(&mut h, |h| {
        h.state().workspaces.len() == 2 && !h.state().busy()
    });
    Ok((h, topic))
}

#[track_caller]
fn wait(h: &mut Window, done: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if done(h) {
            return;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
}

fn open(h: &mut Window, workspace: &Workspace, reader: Reader) {
    h.state_mut().open_details(workspace.clone());
    draft(h).links.lookup = Lookup::reading(reader);
    wait(h, |h| {
        h.query_by_label("Unlink ENG-1, linear.app/team/issue/ENG-1")
            .is_some()
    });
}

fn draft(h: &mut Window) -> &mut Details {
    match &mut h.state_mut().prompt {
        Some(Prompt::Details(draft)) => draft,
        _ => panic!("no details are open"),
    }
}

fn linked(h: &Window, workspace: &Workspace) -> Vec<(String, bool)> {
    let app = h.state();
    let project = app.project.as_ref().unwrap();
    let rows = app.store.references(&project.path, &workspace.path);
    rows.unwrap()
        .into_iter()
        .map(|link| (link.url, link.selected))
        .collect()
}

fn second() -> Hit {
    Hit {
        label: "ENG-2 Fix layout".into(),
        detail: "Started".into(),
        next: Next::Read("ENG-2".into()),
    }
}

fn start(_: Source, _: &Path, _: &str) -> io::Result<Start> {
    Ok(Start {
        task: Some(Task {
            url: SECOND.into(),
            review: None,
        }),
        branch: "eng-2".into(),
        prompt: "Text of the issue".into(),
    })
}

fn offline() -> Reader {
    Reader {
        find: |_, _, _, _| Err(io::Error::other("Could not reach the service.")),
        ..Default::default()
    }
}

#[test]
fn links_are_changed_with_the_name_and_reach_the_card_once_saved() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let found = Reader {
        find: |_, _, _, query| {
            assert_eq!(query, SECOND);
            Ok(vec![second()])
        },
        start,
    };
    open(&mut h, &topic, found);
    press(&mut h, "Unlink GitLab #3, gitlab.com/team/app/-/issues/3");
    assert!(h.query_by_label_contains("Unlink GitLab #3").is_none());
    // Not on the next row's button, which would remove that one too.
    assert!(h.get_by_label("Add link…").is_focused());
    draft(&mut h).name = "Layout".into();
    press(&mut h, "Add link…");
    // The pasted URL says that it is from Linear.
    h.input_mut().events.push(egui::Event::Text(SECOND.into()));
    wait(&mut h, |h| h.query_by_label("ENG-2 Fix layout").is_some());
    press(&mut h, "ENG-2 Fix layout");
    wait(&mut h, |h| h.query_by_label("Add link").is_some());
    press(&mut h, "Add link");
    h.get_by_label("Unlink ENG-2, linear.app/team/issue/ENG-2");
    h.get_by_label("2 linked");
    let row = |url: &str, selected| (url.to_owned(), selected);
    assert_eq!(linked(&h, &topic), [row(FIRST, true), row(GITLAB, false)]);

    // Meanwhile the command line links another item and sets the status.
    let store = h.state().store.clone();
    let project = h.state().project.clone().unwrap();
    let other = "https://team.atlassian.net/browse/DEV-3";
    store.update_reference(&project, &topic, other, Edit::Attach)?;
    let status = Patch {
        status: Some("review".into()),
        ..Default::default()
    };
    store.workspace_metadata(&project, &topic, status)?;
    press(&mut h, "Save");
    wait(&mut h, |h| h.state().prompt.is_none() && !h.state().busy());
    assert!(h.state().error.is_none(), "{:?}", h.state().error);
    assert_eq!(
        linked(&h, &topic),
        [row(FIRST, true), row(other, false), row(SECOND, true)]
    );
    let meta = &h.state().metadata[&topic.path];
    assert_eq!(meta.name.as_deref(), Some("Layout"));
    assert_eq!(meta.status.as_deref(), Some("review"));
    // Tasks opens this workspace for the issue from now on.
    wait(&mut h, |h| {
        let app = h.state();
        let links = app.task_links_for(app.project.as_ref().unwrap());
        links.label(Some(SECOND)) == "Open" && h.query_by_label("ENG-2").is_some()
    });
    Ok(())
}

#[test]
fn a_refused_save_keeps_what_was_typed_and_changes_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let before = linked(&h, &topic);
    let project = h.state().project.clone().unwrap();
    let typed = |h: &mut Window| {
        draft(h).comment = "typed here".into();
        let link = Reference::parse(SECOND).unwrap();
        draft(h).links.add(link, "Fix layout".into());
        press(h, "Unlink ENG-1, linear.app/team/issue/ENG-1");
    };
    let refused = |h: &mut Window, why: &str| {
        press(h, "Save");
        wait(h, |h| !h.state().busy() && h.state().error.is_some());
        h.run_steps(2);
        h.get_by_label_contains(why);
        h.get_by_label("Unlink ENG-2, linear.app/team/issue/ENG-2");
        assert!(h.query_by_label_contains("Unlink ENG-1").is_none());
        let draft = draft(h);
        assert_eq!((&*draft.comment, draft.saving), ("typed here", false));
    };
    open(&mut h, &topic, offline());
    let asked = crate::unsent::tests::asked;
    assert!(asked(&h).is_empty());
    typed(&mut h);
    assert!(asked(&h)[0].starts_with("Notes on a workspace"));
    let newer = Patch {
        comment: Some("newer".into()),
        ..Default::default()
    };
    h.state()
        .store
        .workspace_metadata(&project, &topic, newer)?;
    refused(&mut h, "Notes changed since you opened them.");
    assert_eq!(linked(&h, &topic), before);
    press(&mut h, "Cancel");
    open(&mut h, &topic, offline());
    assert_eq!(draft(&mut h).comment, "newer");

    typed(&mut h);
    git(&project.path, &["worktree", "remove", "../topic"]);
    refused(&mut h, "This workspace was removed or replaced");
    Ok(())
}

#[test]
fn the_pull_request_linked_in_checks_is_listed_and_unlinked_like_the_others() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let project = h.state().project.clone().unwrap();
    let link = PullLink {
        repo: "team/app".into(),
        number: 7,
        ..Default::default()
    };
    let store = h.state().store.clone();
    store.set_pull_link(&project, &topic, link.clone())?;
    open(&mut h, &topic, offline());
    h.get_by_label("3 linked");
    press(&mut h, "Unlink PR #7, github.com/team/app/pull/7");
    press(&mut h, "Save");
    wait(&mut h, |h| h.state().prompt.is_none() && !h.state().busy());
    let saved = h.state().metadata[&topic.path].pull.clone();
    assert_eq!(
        saved,
        Some(PullLink {
            hidden: true,
            ..link
        })
    );
    open(&mut h, &topic, offline());
    h.get_by_label("2 linked");
    Ok(())
}

#[test]
fn escape_closes_the_lookup_first_and_an_item_left_in_it_holds_the_save() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    open(&mut h, &topic, offline());
    press(&mut h, "Add link…");
    h.input_mut().events.push(egui::Event::Text(FIRST.into()));
    wait(&mut h, |h| {
        h.query_by_label("Link without checking").is_some()
    });
    h.get_by_label("Could not reach the service.");
    press(&mut h, "Save");
    h.get_by_label_contains("The item in the lookup is not linked yet.");
    press(&mut h, "Link without checking");
    h.get_by_label("ENG-1 is already linked.");
    assert!(h.query_by_label_contains("not linked yet").is_none());
    press(&mut h, "Add link…");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!draft(&mut h).links.lookup.active);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().prompt.is_none());
    Ok(())
}

#[test]
fn an_item_chosen_without_typing_holds_the_save_too() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    // Linear lists the user's issues before anything is typed.
    let recent = Reader {
        find: |_, _, _, _| Ok(vec![second()]),
        start,
    };
    open(&mut h, &topic, recent);
    press(&mut h, "Add link…");
    press(&mut h, "Linear");
    wait(&mut h, |h| h.query_by_label("ENG-2 Fix layout").is_some());
    press(&mut h, "ENG-2 Fix layout");
    wait(&mut h, |h| h.query_by_label("Add link").is_some());
    press(&mut h, "Save");
    h.get_by_label_contains("The item in the lookup is not linked yet.");
    press(&mut h, "Add link");
    press(&mut h, "Save");
    wait(&mut h, |h| h.state().prompt.is_none() && !h.state().busy());
    assert!(linked(&h, &topic).contains(&(SECOND.into(), true)));
    Ok(())
}

#[test]
fn enter_in_the_name_saves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    open(&mut h, &topic, offline());
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Display Name")
        .focus();
    h.run_steps(2);
    let typed = egui::Event::Text("Layout".into());
    h.input_mut().events.push(typed);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    wait(&mut h, |h| h.state().prompt.is_none() && !h.state().busy());
    let saved = h.state().metadata[&topic.path].name.clone();
    assert_eq!(saved.as_deref(), Some("Layout"));
    Ok(())
}

#[test]
fn a_link_that_is_removed_and_added_again_stays_as_it_was() {
    let link = |url| Reference::parse(url).unwrap();
    let saved = |selected| Links {
        read: Some(Ok(WorkspaceDetails {
            links: vec![Reference {
                selected,
                ..link(FIRST)
            }],
            ..Default::default()
        })),
        ..Default::default()
    };
    let mut links = saved(true);
    links.remove(link(FIRST).key);
    assert_eq!(links.rows().count(), 0);
    links.add(link(FIRST), "One".into());
    assert!(links.edits.is_empty() && links.refused.is_none());
    links.add(link(SECOND), "Two".into());
    links.remove(link(SECOND).key);
    assert!(links.edits.is_empty());
    // A chat mentioned this one: adding it makes it the workspace's own.
    let mut links = saved(false);
    links.add(link(FIRST), "One".into());
    assert_eq!((links.edits.add.len(), links.rows().count()), (1, 1));
}
