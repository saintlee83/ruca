use super::*;
use crate::{
    cli_requests::tests::{Harness, front, owned, request},
    job::calm::settle,
};
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::kittest::Queryable;
use ruca_sessions::{
    control,
    desktop::{Command, browser::Permit},
};
use std::{io, path::Path};

const URL: &str = "https://EXAMPLE.invalid:443/docs/read?q=2#details";
const EXACT: &str = "https://example.invalid/docs/read?q=2#details";

fn propose(h: &Harness, path: &Path, url: Option<&str>) -> io::Result<(Permit, Command)> {
    let store = &h.state().store;
    let project = store.get(path)?;
    store.grant_repo_settings(&project)?;
    let (lease, proposal) = Permit::issue(
        store,
        &project,
        &project.path,
        &control::open_directory(path)?,
        Uuid::new_v4(),
        url.map(str::to_string),
    )?;
    Ok((lease, Command::ReviewBrowser(Box::new(proposal))))
}

fn click(h: &mut Harness, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.run_steps(2);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    settle(h);
}

#[test]
fn a_review_shows_the_exact_destination_and_requires_a_fresh_local_click() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let count = h.state().benches[&path].list.len();
    let label = path.display().to_string().escape_debug().to_string();
    let previous = h.query_all_by_label(&label).count();
    let (permit, proposal) = propose(&h, &path, Some(URL))?;
    let accepted = request(&mut h, proposal.clone()).unwrap();
    assert_eq!(accepted.message, SUBMITTED);
    assert!(accepted.terminal.is_none() && accepted.terminals.is_empty());
    h.run_steps(4);
    h.get_by_label("Review a browser request");
    h.get_by_label("https://example.invalid");
    h.get_by_label(EXACT);
    h.get_by_label(URL);
    assert!(h.query_all_by_label(&label).count() > previous);
    assert_eq!(front(&h, &path), before);
    assert_eq!(h.state().benches[&path].list.len(), count);
    assert!(request(&mut h, proposal.clone()).is_err());
    click(&mut h, "Open in new tab");
    assert!(!h.state().reviewing_browser());
    let Some(Tab::BrowserPage(id)) = h.state().front_tab() else {
        panic!("no Ruca tab")
    };
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), count + 1);
    assert!(tabs.index_of(&before).is_some());
    assert_eq!(tabs.browser_pages.saved_address(*id), Some(EXACT));
    assert_eq!(permit.receiver().wait()?, Decision::Opened);
    assert!(request(&mut h, proposal).is_err());
    Ok(())
}

#[test]
fn a_short_window_keeps_decline_visible_until_the_end_of_the_address_is_reached() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(6);
    h.get_by_label("Open in new tab");

    h.set_size(egui::vec2(380., 240.));
    h.run_steps(6);
    let screen = h.ctx.screen_rect();
    assert!(screen.contains_rect(h.get_by_label("Decline").rect()));
    assert!(screen.contains_rect(h.get_by_label("Scroll down to review").rect()));
    assert!(h.query_by_label("Open in new tab").is_none());
    assert_eq!(front(&h, &path), before);
    for _ in 0..12 {
        if h.query_by_label("Open in new tab").is_some() {
            break;
        }
        h.key_press(egui::Key::PageDown);
        h.run_steps(18);
    }
    assert!(screen.contains_rect(h.get_by_label("Open in new tab").rect()));
    h.key_press(egui::Key::PageUp);
    h.run_steps(18);
    assert!(h.query_by_label("Open in new tab").is_none());
    click(&mut h, "Decline");
    assert_eq!(front(&h, &path), before);
    assert_eq!(permit.receiver().wait()?, Decision::Declined);
    Ok(())
}

#[test]
fn a_long_browser_address_needs_a_fresh_click_after_scrolling() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let url = format!("https://example.invalid{}/last", "/section".repeat(360));
    let (permit, command) = propose(&h, &path, Some(&url))?;
    h.set_size(egui::vec2(640., 400.));
    request(&mut h, command).unwrap();
    h.run_steps(6);
    h.get_by_label("Scroll down to review");
    assert!(h.query_by_label("Open in new tab").is_none());
    let pos = h.ctx.screen_rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0., -5000.),
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
    assert_eq!(front(&h, &path), before);
    click(&mut h, "Open in new tab");
    assert_eq!(permit.receiver().wait()?, Decision::Opened);
    let Some(Tab::BrowserPage(id)) = h.state().front_tab() else {
        panic!("no browser tab after local confirmation")
    };
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.browser_pages.saved_address(*id), Some(url.as_str()));
    Ok(())
}

#[test]
fn an_empty_tab_cannot_inherit_a_home_page_and_escape_opens_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    h.state_mut().settings.browser_home_page = URL.into();
    let before = front(&h, &path);
    let (permit, command) = propose(&h, &path, None)?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(!h.state().reviewing_browser());
    assert_eq!(front(&h, &path), before);
    assert_eq!(permit.receiver().wait()?, Decision::Declined);

    let (permit, command) = propose(&h, &path, None)?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    h.get_by_label("Blank tab");
    click(&mut h, "Open blank tab");
    let Some(Tab::BrowserPage(id)) = h.state().front_tab() else {
        panic!("no blank tab")
    };
    assert!(
        h.state().benches[&path]
            .browser_pages
            .saved_address(*id)
            .is_none()
    );
    assert_eq!(permit.receiver().wait()?, Decision::Opened);
    Ok(())
}

#[test]
fn disconnect_timeout_or_a_replaced_grant_invalidates_the_button() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    drop(permit);
    click(&mut h, "Open in new tab");
    assert!(!h.state().reviewing_browser());
    assert_eq!(front(&h, &path), before);
    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    h.state_mut()
        .instance
        .as_mut()
        .unwrap()
        .commands
        .browser
        .review
        .as_mut()
        .unwrap()
        .until = Instant::now();
    settle(&mut h);
    assert!(!h.state().reviewing_browser());
    assert_eq!(permit.receiver().wait()?, Decision::Expired);
    assert_eq!(front(&h, &path), before);

    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    let store = h.state().store.clone();
    store.remove(&path)?;
    let project = store.add(&path)?;
    store.grant_repo_settings(&project)?;
    click(&mut h, "Open in new tab");
    assert!(!h.state().reviewing_browser());
    assert_eq!(front(&h, &path), before);
    assert_eq!(permit.receiver().wait()?, Decision::Invalidated);
    Ok(())
}

#[test]
fn the_editor_never_changes_workspace_or_treats_the_address_as_another_command() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let other = temp.path().join("other");
    std::fs::create_dir(&other)?;
    h.state().store.add(&other)?;
    let (_permit, command) = propose(&h, &other, Some(URL))?;
    assert!(request(&mut h, command).is_err());
    let (_permit, mut command) = propose(&h, &path, Some(URL))?;
    let Command::ReviewBrowser(ref mut proposal) = command else {
        unreachable!()
    };
    proposal.url = Some("javascript:alert(1)".to_string());
    assert!(request(&mut h, command).is_err());
    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    h.state_mut().page = Page::Settings;
    settle(&mut h);
    assert_eq!(permit.receiver().wait()?, Decision::Invalidated);
    assert_eq!(h.state().workspace.as_ref(), Some(&path));
    assert_eq!(front(&h, &path), before);
    Ok(())
}

#[test]
fn escape_on_the_frame_that_finishes_the_check_wins() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = owned(temp.path())?;
    let before = front(&h, &path);
    let (permit, command) = propose(&h, &path, Some(URL))?;
    request(&mut h, command).unwrap();
    h.run_steps(4);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let review = app
        .instance
        .as_mut()
        .unwrap()
        .commands
        .browser
        .review
        .as_mut()
        .unwrap();
    let guard = review.proposal.verify(&app.store)?;
    let (ready, wait) = std::sync::mpsc::channel();
    review.check = Some(Job::start(&ctx, move || {
        ready.send(()).unwrap();
        Ok(guard)
    }));
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(!h.state().reviewing_browser());
    assert_eq!(permit.receiver().wait()?, Decision::Declined);
    assert_eq!(front(&h, &path), before);
    Ok(())
}
