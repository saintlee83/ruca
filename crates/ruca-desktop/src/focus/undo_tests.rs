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
