use super::*;
use crate::{Navigation, Store};
use egui::{Event, Key, Modifiers, PointerButton};
use egui_kittest::{Harness, kittest::Queryable};
use std::{io, path::Path};
type Window = Harness<'static, Desktop>;

// Exercise the actual modal hit areas (the controls under the scrim can
// have the same accessible names).
fn click(h: &mut Window, label: &str) {
    let pos = h
        .get_all_by_label(label)
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap_or_else(|| panic!("no {label}"))
        .rect()
        .center();
    assert!(h.ctx.screen_rect().contains(pos), "{label} at {pos:?}");
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(4);
}

fn editor(root: &Path) -> io::Result<Window> {
    let mut h = crate::tests::window(root)?;
    h.state_mut().settings.notifications = false;
    h.state_mut().settings.autosave = false;
    h.state_mut().right_sidebar_open = false;
    h.state_mut().next = Some(Navigation::File("notes".into()));
    h.run_steps(4);
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let index = tabs.front;
    tabs.move_to_group(index, true, false, false);
    tabs.focus(index);
    h.run_steps(3);
    h.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .focus();
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("진행 중".into()));
    h.run_steps(3);
    assert!(h.state().has_edits());
    Ok(h)
}

fn open(h: &mut Window) {
    h.get_by_label_contains("Getting started ·").click();
    h.run_steps(4);
    h.get_by_label("Review setup");
}

#[test]
fn setup_guide_is_independent_of_first_launch_and_cancel_returns_to_the_split_input()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = editor(tmp.path())?;
    let path = h.state().workspace.clone().unwrap();
    let original = h.state().benches[&path].group_fronts().unwrap();
    let input = h.ctx.memory(|m| m.focused()).unwrap();
    let onboarded = h.state().settings.onboarded;
    open(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.state().onboarding.is_none());
    assert_eq!(h.state().benches[&path].group_fronts(), Some(original));
    assert_eq!(h.state().benches[&path].list.len(), 3);
    assert_eq!(h.state().settings.onboarded, onboarded);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    open(&mut h);
    click(&mut h, "○ Turn on notifications");
    click(&mut h, "Notification settings");
    assert!(h.state().onboarding.is_none());
    assert_eq!(h.state().page, Page::Settings);
    assert_eq!(h.state().settings_pane, Pane::Notifications);
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert!(h.state().has_edits());
    Ok(())
}

#[test]
fn checklist_browser_action_uses_the_active_strip_and_keeps_the_dirty_file() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = editor(tmp.path())?;
    let path = h.state().workspace.clone().unwrap();
    let left = h.state().benches[&path].group_fronts().unwrap().0;
    open(&mut h);
    click(&mut h, "✓ Open a browser tab");
    click(&mut h, "New browser tab");
    let tabs = &h.state().benches[&path];
    assert!(matches!(tabs.front(), Some(Tab::BrowserPage(_))));
    assert!(tabs.in_group(tabs.front));
    assert_eq!(tabs.group_fronts().unwrap().0, left);
    assert_eq!(tabs.list.len(), 4);
    assert!(h.state().has_edits() && h.state().onboarding.is_none());
    Ok(())
}

#[test]
fn checklist_hidden_in_sidebar_remains_available_from_general_settings() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    open(&mut h);
    click(&mut h, "Hide from sidebar");
    assert!(h.state().settings.checklist_hidden && h.state().onboarding.is_none());
    assert!(h.query_by_label_contains("Getting started ·").is_none());
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(4);
    h.get_by_label("Getting started").click();
    h.run_steps(4);
    click(&mut h, "Show in sidebar");
    assert_eq!(h.state().page, Page::Settings);
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    assert!(!h.state().settings.checklist_hidden);
    h.get_by_label_contains("Getting started ·");
    Ok(())
}

#[test]
fn checklist_empty_profile_opens_the_add_project_form_without_creating_anything() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(tmp.path().join("profile")))?;
    app.settings.notifications = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(760., 480.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    let ctx = h.ctx.clone();
    h.state_mut().open_checklist(&ctx);
    h.run_steps(5);
    h.get_by_label("Add your first project");
    click(&mut h, "Add a project…");
    h.get_by_label("Add a project");
    assert!(matches!(
        h.state().form,
        Some(crate::Form::Project {
            step: crate::AddStep::Start,
            ..
        })
    ));
    assert!(h.state().onboarding.is_none() && h.state().projects.is_empty());
    Ok(())
}

#[test]
fn the_step_for_a_browser_tab_stays_done_when_the_tab_is_closed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    let path = h.state().workspace.clone().unwrap();
    // The window of the tests begins with one.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    while let Some(at) =
        (tabs.list.iter()).position(|tab| matches!(tab, Tab::Browser | Tab::BrowserPage(_)))
    {
        tabs.close(at);
    }
    h.run_steps(3);
    open(&mut h);
    h.get_by_label("✓ Open a browser tab");
    Ok(())
}

#[test]
fn the_guide_leads_to_task_sources_and_to_the_setup_script_of_the_project() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    open(&mut h);
    click(&mut h, "○ Connect a task source");
    click(&mut h, "Set up task sources");
    h.get_by_label("Set up task sources");
    // Found once, there or in the guide, it stays done.
    let onboarding = h.state_mut().onboarding.as_mut().unwrap();
    assert!(onboarding.guide.is_none());
    // The step looks for itself, and a later answer would take the place of this one.
    onboarding.checking = None;
    onboarding.github = Some(super::super::GitHub::Connected);
    h.run_steps(2);
    h.state_mut().onboarding = None;
    h.run_steps(2);
    open(&mut h);
    h.get_by_label("✓ Connect a task source");

    // A plain folder has no setup script.
    click(&mut h, "○ Automate workspace setup");
    h.get_by_label("Add Git project");
    h.state_mut().projects[0].kind = ProjectKind::Git;
    h.run_steps(2);
    click(&mut h, "Setup script settings");
    let page = h.state().settings_project.as_ref().unwrap();
    let project = page.project.path.to_string_lossy().into_owned();
    assert!(h.state().onboarding.is_none() && h.state().page == Page::Settings);
    let app = h.state_mut();
    assert!(!app.has_setup_script());
    let script = "npm ci".to_owned();
    app.settings.local_setup.insert(project.clone(), script);
    assert!(app.has_setup_script());
    app.settings.skip_setup.insert(project);
    assert!(!app.has_setup_script());
    Ok(())
}
