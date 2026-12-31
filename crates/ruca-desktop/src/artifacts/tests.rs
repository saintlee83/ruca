use super::*;

#[test]
fn an_artifact_s_size_reads_in_its_unit() {
    assert_eq!(size(512), "512 B");
    assert_eq!(size(2048), "2.0 KB");
    assert_eq!(size(3 << 20), "3.0 MB");
}

use crate::{Page, Tab};
use egui_kittest::{Harness, kittest::Queryable};

type Window = Harness<'static, Desktop>;

const HTML: &str = r#"<!doctype html><head><title>Ignored title</title>
<style>@import "https://blocked.invalid/site.css";</style></head><body>
<h1>Overview &amp; 결과</h1><p>Headline <strong>in bold</strong></p>
<a href="file:///not-local">Local label only</a><img src="https://blocked.invalid/pixel" alt="Image description">
<iframe src="https://blocked.invalid/frame">Ignored frame</iframe>
<script type="text/plain">Ignored script</script>
<ul><li>First</li><li>Second</li></ul></body>"#;

fn html(text: &str) -> ruca_artifacts::Document<'_> {
    ruca_artifacts::Document {
        filename: "report.html",
        title: Some("Report"),
        mime: "text/html",
        content: text,
    }
}

fn fixture(root: &Path) -> io::Result<(Window, Artifacts, Metadata)> {
    let mut h = crate::tests::window(root)?;
    let path = h.state().workspace.clone().unwrap();
    let store = Artifacts::at(h.state().store.profile_dir(), &path)?;
    let row = store.publish("report", &html(HTML))?;
    store.publish(
        "notes",
        &ruca_artifacts::Document {
            filename: "notes.md",
            title: Some("Notes"),
            mime: "text/markdown",
            content: "# News\n\n[Nothing opens](https://blocked.invalid)\n",
        },
    )?;
    h.state_mut().page = Page::Artifacts;
    h.run_steps(4);
    Ok((h, store, row))
}

fn click_modal(h: &mut Window, name: &str) {
    let pos = h.get_by_label(name).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(4);
}

#[test]
fn static_snapshot_uses_no_resources_scripts_or_persisted_url_and_reopens_as_blank()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _, row) = fixture(temp.path())?;
    h.get_by_label("Actions for Report").click();
    h.run_steps(3);
    h.get_by_label("View details").click();
    h.run_steps(4);
    h.get_by_label("Overview & 결과");
    h.get_by_label("Headline in bold");
    for unsafe_text in [
        "Ignored script",
        "Ignored frame",
        "Ignored title",
        "blocked.invalid",
    ] {
        assert!(h.query_by_label_contains(unsafe_text).is_none());
    }
    assert!(h.query_by_role(egui::accesskit::Role::Link).is_none());
    h.get_by_label("Source").click();
    h.run_steps(3);
    h.get_by_label_contains("<!doctype html>");
    h.get_by_label("Preview").click();
    h.run_steps(3);
    h.get_by_label("Open in Ruca Browser").click();
    h.run_steps(4);
    assert_eq!(h.state().page, Page::Workbench);
    h.get_by_label("Overview & 결과");
    let path = h.state().workspace.clone().unwrap();
    let Some(Tab::BrowserPage(id)) = h.state().front_tab() else {
        panic!("missing document tab")
    };
    let id = *id;
    let tabs = &h.state().benches[&path];
    assert_eq!(
        tabs.browser_pages.title(id).as_deref(),
        Some("Report · Artifact")
    );
    assert_eq!(tabs.browser_pages.saved_address(id), None);
    assert!(h.state().browser.address().is_none());
    let snapshot = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
    assert!(!snapshot.contains(&row.slug) && !snapshot.contains("blocked.invalid"));
    assert!(
        !h.output()
            .platform_output
            .commands
            .iter()
            .any(|command| matches!(command, egui::OutputCommand::OpenUrl(_)))
    );
    h.get_by_label("Back to Artifacts").click();
    h.run_steps(4);
    h.get_by_label("Open in Ruca Browser").click();
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(),Some(Tab::BrowserPage(other)) if *other==id));
    let index = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, index);
    h.run_steps(3);
    h.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::T,
    );
    h.run_steps(3);
    assert!(h.query_by_label("Overview & 결과").is_none());
    assert!(matches!(h.state().front_tab(), Some(Tab::BrowserPage(_))));
    Ok(())
}

#[test]
fn row_menu_and_context_menu_copy_the_same_revision_and_bulk_delete_only_visible_rows()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    for (action, expected) in [
        ("Copy source", HTML),
        ("Copy artifact ID", row.slug.as_str()),
    ] {
        h.get_by_label("Report").click_secondary();
        h.run_steps(3);
        h.get_by_label(action).click();
        h.step();
        assert!(
            h.output()
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(expected.to_owned()))
        );
        h.run_steps(3);
    }
    h.get_by_label("Select all shown").click();
    h.run_steps(4);
    assert_eq!(h.state().artifacts.picked.len(), 2);
    h.get_by_label("HTML").click();
    h.run_steps(3);
    assert_eq!(h.state().artifacts.picked.len(), 1);
    h.state_mut()
        .settings
        .skipped_confirmations
        .push("delete-artifact".into());
    h.get_by_label("Delete selected").click();
    h.run_steps(3);
    h.get_by_label_contains("• Report (");
    assert!(h.query_by_label("Don't ask again").is_none());
    click_modal(&mut h, "Cancel");
    assert_eq!(store.list(None, 100)?.artifacts.len(), 2);
    h.get_by_label("Delete selected").click();
    h.run_steps(3);
    click_modal(&mut h, "Delete");
    assert_eq!(store.list(None, 100)?.artifacts.len(), 1);
    assert_eq!(store.lookup("notes")?.revision, 1);
    assert!(h.state().artifacts.picked.is_empty());
    Ok(())
}

#[test]
fn refresh_during_confirmation_cannot_delete_a_newer_revision_and_escape_closes_the_drawer_first()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    h.get_by_label("Report").click();
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Artifacts);
    assert!(h.state().artifacts.open.is_none());
    h.get_by_label("Report").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete artifact").click();
    h.run_steps(3);
    let newer = store.update(&row.slug, row.revision, &html("<h1>Revision two</h1>"))?;
    h.state_mut().artifacts.loaded = None;
    h.run_steps(3);
    click_modal(&mut h, "Delete");
    assert_eq!(store.show(&newer.slug)?.revision, newer.revision);
    assert!(h.state().artifacts.error.is_some());
    h.get_by_label("Refresh").click();
    h.run_steps(3);
    h.get_by_label("Report").click();
    h.run_steps(3);
    h.get_by_label("Revision two");
    assert!(h.query_by_label("Overview & 결과").is_none());
    Ok(())
}

#[test]
fn a_new_workspace_cannot_inherit_pending_deletion_metadata_selection_or_preview() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    h.get_by_label("Report").click();
    h.run_steps(3);
    let folder = temp.path().join("other");
    std::fs::create_dir(&folder)?;
    let other = h.state().store.add(&folder)?;
    let page = &mut h.state_mut().artifacts;
    page.picked.insert(row.slug.clone(), row.revision);
    page.deleting = page.picked.clone();
    h.state_mut().select_project(Some(other), None);
    h.run_steps(3);
    let page = &h.state().artifacts;
    assert!(page.deleting.is_empty() && page.picked.is_empty() && page.open.is_none());
    h.get_by_label("No shared artifacts");
    assert!(h.query_by_label("Overview & 결과").is_none());
    assert_eq!(store.show(&row.slug)?.revision, row.revision);
    Ok(())
}

#[test]
fn large_documents_are_read_in_revision_bound_chunks_without_splitting_utf8() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    let text = format!("{}한글", "x".repeat(MAX_CHUNK as usize - 1));
    let updated = store.update(&row.slug, row.revision, &html(&text))?;
    assert!(content(&store, &row).is_err());
    let page = &mut h.state_mut().artifacts;
    let local = page.store.clone().unwrap();
    let ctx = egui::Context::default();
    assert!(
        page.request(
            &ctx,
            local,
            Action::Read(Arc::new(updated), Destination::Drawer)
        )
        .is_none()
    );
    assert!(page.pending.is_some());
    let until = Instant::now() + Duration::from_secs(10);
    while h.state().artifacts.pending.is_some() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    assert_eq!(
        h.state().artifacts.open.as_ref().unwrap().document.source,
        text
    );
    Ok(())
}

#[test]
fn narrow_drawers_recover_the_list_and_revisited_tabs_refuse_unpublished_content() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    h.set_size(egui::vec2(625., 640.));
    h.run_steps(3);
    h.get_by_label("Report").click();
    h.run_steps(3);
    h.get_by_label("Overview & 결과");
    assert!(h.query_by_label("Select all shown").is_none());
    h.get_by_label("Close artifact").click();
    h.run_steps(3);
    h.get_by_label("Select all shown");
    let trigger = h.get_by_label("Actions for Report").rect();
    assert!(
        h.ctx.screen_rect().contains_rect(trigger),
        "artifact actions {trigger:?} outside {:?}",
        h.ctx.screen_rect()
    );
    h.get_by_label("Actions for Report").click();
    h.run_steps(3);
    h.get_by_label("Open in Ruca Browser").click();
    h.run_steps(3);
    h.get_by_label("Overview & 결과");
    // It stays while the database cannot be read.
    let database = (h.state().store.profile_dir()).join("published-artifacts.sqlite3");
    let kept = std::fs::read(&database)?;
    std::fs::write(&database, "not a database")?;
    for page in [Page::Artifacts, Page::Workbench] {
        h.state_mut().page = page;
        h.run_steps(3);
    }
    h.get_by_label("Overview & 결과");
    std::fs::write(&database, kept)?;
    h.state_mut().page = Page::Artifacts;
    h.run_steps(3);
    store.unpublish(&row.slug, row.revision)?;
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    h.get_by_label("This revision is no longer available.");
    assert!(h.query_by_label("Overview & 결과").is_none());
    assert!(h.query_by_label("Copy source").is_none());
    Ok(())
}

#[test]
fn a_failed_reading_of_the_list_is_told_until_the_next_one_works() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, store, _) = fixture(temp.path())?;
    let folder = h.state().workspace.clone().unwrap();
    h.get_by_label("Report").click();
    h.run_steps(3);
    std::fs::write(
        temp.path().join("published-artifacts.sqlite3"),
        "not a database",
    )?;
    let unreadable = Artifacts::at(temp.path(), &folder)?;
    let ctx = h.ctx.clone();
    let page = &mut h.state_mut().artifacts;
    page.error = Some("Deleted 0 of 1.".into());
    page.refresh(&ctx, read_all(&unreadable));
    assert!(page.unlisted.is_some());
    // What was read before stays, with the artifact that is open.
    assert_eq!(page.listed.len(), 2);
    assert!(page.open.is_some());
    page.refresh(&ctx, read_all(&store));
    assert_eq!(page.listed.len(), 2);
    assert_eq!(page.unlisted, None);
    // What a deletion said is not the list's to take back.
    assert!(page.error.is_some());
    Ok(())
}

#[test]
#[cfg(unix)]
fn what_became_of_the_folder_is_found_by_a_look_and_not_by_each_frame() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _, _) = fixture(temp.path())?;
    let folder = h.state().workspace.clone().unwrap();
    let away = temp.path().join("away");
    let replace = || {
        std::fs::rename(&folder, &away)?;
        std::fs::create_dir(&folder)
    };
    let look = |h: &mut Window| {
        h.state_mut().artifacts.loaded = None;
        h.run_steps(3);
    };
    replace()?;
    h.run_steps(3);
    h.get_by_label("Report");
    look(&mut h);
    h.get_by_label("No shared artifacts");
    std::fs::remove_dir(&folder)?;
    std::fs::rename(&away, &folder)?;
    look(&mut h);
    h.get_by_label("Report").click();
    h.run_steps(3);
    h.get_by_label("Open in Ruca Browser").click();
    h.run_steps(4);
    replace()?;
    h.run_steps(3);
    h.get_by_label("Overview & 결과");
    for page in [Page::Artifacts, Page::Workbench] {
        h.state_mut().page = page;
        h.run_steps(3);
    }
    h.get_by_label("This revision is no longer available.");
    Ok(())
}

#[test]
#[cfg(unix)]
fn a_disk_that_does_not_answer_holds_up_no_artifact() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, store, row) = fixture(temp.path())?;
    let notes = store.lookup("notes")?;
    let folder = h.state().workspace.clone().unwrap();
    std::fs::create_dir(folder.join(".git"))?;
    std::fs::write(folder.join(".git/HEAD"), "")?;
    let disk = crate::reach::tests::Away::new(&folder)?;
    crate::reach::GLANCE.set(Duration::ZERO);
    store.unpublish(&row.slug, row.revision)?;
    h.state_mut().artifacts.loaded = None;
    h.run_steps(3);
    let until = Instant::now() + Duration::from_secs(60);
    let _writer = disk.answer_probe(|| {
        h.run_steps(3);
        assert!(h.state().artifacts.looking.is_some());
        h.get_by_label("Report");
    })?;
    while h.query_by_label("Report").is_some() {
        assert!(Instant::now() < until, "the list was never read again");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.get_by_label("Notes");
    let page = &h.state().artifacts;
    assert!(page.unlisted.is_none());
    assert_eq!(page.listed.len(), 1);
    assert_eq!(page.listed[0].slug, notes.slug);
    assert_eq!(page.listed[0].revision, notes.revision);
    Ok(())
}
