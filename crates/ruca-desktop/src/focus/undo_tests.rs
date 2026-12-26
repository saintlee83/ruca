//! A field shows one item after another, and what Undo brings back must be of the one it shows.
use crate::{Desktop, Page, sidebar::Prompt, state::QuickCommand};
use eframe::egui::{Event, Key, Modifiers, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

#[test]
fn undo_in_a_field_never_brings_back_the_text_of_the_item_shown_before() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = ruca_workspace::Store::new(root.path().join("state"));
    for name in ["alpha", "beta"] {
        let folder = root.path().join(name);
        std::fs::create_dir(&folder)?;
        store.add(&folder)?;
    }
    let mut app = Desktop::new(store)?;
    let command = |text: &str| QuickCommand {
        label: format!("Run {text}"),
        text: text.into(),
        ..Default::default()
    };
    app.settings.quick_commands = vec![command("one"), command("two")];
    let mut h = Harness::builder()
        .with_size(vec2(1280., 1600.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    // One new item after another has the same field.
    for typed in ["echo new", ""] {
        h.state_mut().quick_edit = Some((None, QuickCommand::default()));
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Command").focus();
        h.run_steps(6);
        if typed.is_empty() {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            h.run_steps(2);
        } else {
            h.input_mut().events.push(Event::Text(typed.into()));
            h.run_steps(6);
        }
        let edited = h.state_mut().quick_edit.take().unwrap().1;
        assert_eq!(edited.text, typed);
        h.run_steps(3);
    }
    let workspace = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    type Show<'a> = &'a dyn Fn(&mut Desktop, usize);
    let shows: [(&str, Show<'_>, &str); 5] = [
        (
            "Name",
            &|app, at| {
                let name = ["one", "two"][at].to_owned();
                app.prompt = Some(Prompt::Rename {
                    workspace: workspace.clone(),
                    path: name.clone().into(),
                    name,
                });
            },
            "two",
        ),
        (
            "Name",
            &|app, at| {
                let name = ["one", "two"][at].to_owned();
                app.prompt = Some(Prompt::RenameGroup {
                    id: name.clone(),
                    name,
                });
            },
            "two",
        ),
        (
            "Label",
            &|app, at| {
                app.quick_edit = Some((Some(at), app.settings.quick_commands[at].clone()));
            },
            "Run two",
        ),
        (
            "Command",
            &|app, at| {
                app.quick_edit = Some((Some(at), app.settings.quick_commands[at].clone()));
            },
            "two",
        ),
        (
            "Display name",
            &|app, at| {
                app.page = Page::Settings;
                let mut projects = app.projects.clone();
                projects.sort_by(|a, b| a.name.cmp(&b.name));
                app.open_project_page(&ctx, projects.remove(at));
            },
            "beta",
        ),
    ];
    for (field, show, second) in shows {
        for at in [0, 1] {
            show(h.state_mut(), at);
            h.run_steps(4);
            h.get_by_role_and_label(Role::TextInput, field).focus();
            h.run_steps(6);
            if at == 1 {
                for _ in 0..3 {
                    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
                    h.run_steps(2);
                }
                let shown = h.get_by_role_and_label(Role::TextInput, field).value();
                assert_eq!(shown.as_deref(), Some(second), "{field}");
            }
            (h.state_mut().prompt, h.state_mut().quick_edit) = (None, None);
            h.run_steps(3);
        }
    }
    Ok(())
}

type Window<'a> = Harness<'a, Desktop>;

/// What the first field of this name shows. It has the focus from here on.
fn focused(h: &mut Window<'_>, role: Role, name: &str) -> String {
    let nodes = h.get_all_by_role_and_label(role, name);
    let first = nodes.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    let first = first.unwrap();
    first.focus();
    let text = first.value().unwrap_or_default();
    h.run_steps(6);
    text
}

/// Types into the first field of this name.
pub(crate) fn typed(h: &mut Window<'_>, role: Role, name: &str, text: &str) {
    focused(h, role, name);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(6);
}

/// The first field of this name shows `text`, and Undo knows nothing from before.
#[track_caller]
pub(crate) fn undo_keeps(h: &mut Window<'_>, role: Role, name: &str, text: &str) {
    assert_eq!(focused(h, role, name), text, "{name}");
    // One press after another, as they could lead back to it.
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert_eq!(focused(h, role, name), text, "{name}");
    }
}

fn click(h: &mut Window<'_>, label: &str) {
    let nodes = h.get_all_by_label(label);
    let first = nodes.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    first.unwrap().click_accesskit();
    h.run_steps(6);
}

#[test]
fn undo_does_not_follow_the_place_of_a_field() -> io::Result<()> {
    let (line, lines) = (Role::TextInput, Role::MultilineTextInput);
    let root = tempfile::tempdir()?;
    let store = ruca_workspace::Store::new(root.path().join("state"));
    let project = root.path().join("project");
    std::fs::create_dir(&project)?;
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&project)
        .status()?;
    assert!(made.success());
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin)?;
    #[cfg(unix)]
    {
        let agent = bin.join("claude");
        std::fs::write(&agent, "")?;
        std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    }
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    let mut h = Harness::builder()
        .with_size(vec2(1280., 6000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(3);

    // The note of the next workspace, a field that is folded away until it is asked for.
    for text in ["first", ""] {
        h.state_mut().open_worktree_form();
        h.run_steps(4);
        if h.query_by_label("More options").is_none() {
            click(&mut h, "Advanced");
        }
        click(&mut h, "More options");
        undo_keeps(&mut h, lines, "Note", "");
        typed(&mut h, lines, "Note", text);
        h.state_mut().form = None;
        h.run_steps(4);
    }

    // The row after a removed one takes its place.
    let rows = || ["one", "two"].map(|name| (name.to_owned(), format!("{name}/dir")));
    h.state_mut().page = Page::Settings;
    let project = h.state().projects[0].clone();
    let mut page = h.state().project_page(project);
    page.presets = rows().to_vec();
    h.state_mut().settings_project = Some(page);
    h.run_steps(6);
    typed(&mut h, line, "Preset name", "x");
    typed(&mut h, lines, "Preset directories", "x");
    click(&mut h, "Delete");
    undo_keeps(&mut h, line, "Preset name", "two");
    undo_keeps(&mut h, lines, "Preset directories", "two/dir");
    h.state_mut().settings_project = None;

    if cfg!(unix) {
        let env = &mut h.state_mut().settings.agent_env;
        env.insert("claude".into(), rows().to_vec());
        h.state_mut().settings_pane = crate::settings::Pane::Agents;
        h.run_steps(6);
        click(&mut h, "Details");
        let (name, value) = ("Environment variable name", "Environment variable value");
        typed(&mut h, line, name, "x");
        typed(&mut h, line, value, "x");
        click(&mut h, "Remove");
        undo_keeps(&mut h, line, name, "two");
        undo_keeps(&mut h, line, value, "two/dir");
    }

    h.state_mut().settings_pane = crate::settings::Pane::General;
    h.run_steps(6);
    typed(&mut h, line, "App name", "Editor");
    typed(&mut h, line, "Terminal command", "edit");
    click(&mut h, "Add app");
    assert_eq!(h.state().settings.open_in_apps.len(), 1);
    undo_keeps(&mut h, line, "App name", "");
    undo_keeps(&mut h, line, "Terminal command", "");
    Ok(())
}
