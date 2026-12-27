use super::*;
use crate::{AddStep, Form, Tab, tabs::Tabs, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io};

fn start(h: &mut Harness<'_, Desktop>) -> tokio::sync::oneshot::Sender<Paths> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Paths>();
    let ctx = h.ctx.clone();
    h.state_mut()
        .start_picker(&ctx, |_, _| Ok(Box::pin(async move { rx.await.unwrap() })));
    assert!(h.state().native_picker.is_some());
    h.run_steps(2);
    tx
}

fn browse(h: &mut Harness<'_, Desktop>, step: AddStep) {
    h.state_mut().open_project_step(step);
    h.run_steps(3);
    h.get_by_label(if step == AddStep::Start {
        "Browse folder…"
    } else {
        "Choose folder"
    })
    .click();
    h.run_steps(2);
    assert!(h.state().project_picker.is_some());
    assert!(h.state().native_picker.is_none());
    // Only projects can be several at once.
    let several = slot(&h.ctx, |s| match s {
        Slot::Requested(Request { kind, .. }) => Some(matches!(kind, Kind::Folders)),
        _ => None,
    });
    assert_eq!(several, Some(step == AddStep::Start));
}

#[test]
fn several_chosen_folders_close_the_dialog_and_are_all_added() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folders = ["one", "two"].map(|name| root.path().join(name));
    for folder in &folders {
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(folder)
            .status()?;
        assert!(made.success());
    }
    browse(&mut h, AddStep::Start);
    start(&mut h).send(folders.into()).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.state().projects.len() < 3 {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.step();
    }
    assert!(h.state().form.is_none() && h.state().project_picker.is_none());
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn project_picker_handles_cancel_parent_and_plain_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut harness = window(root.path())?;
    let folder = root.path().join("plain");
    fs::create_dir(&folder)?;
    for step in [AddStep::Clone, AddStep::Create, AddStep::Start] {
        browse(&mut harness, step);
        start(&mut harness).send(vec![]).unwrap();
        harness.run_steps(3);
        assert!(harness.state().project_picker.is_none());
        assert!(
            matches!(&harness.state().form, Some(Form::Project { step: current,path,.. }) if *current==step && path.is_empty())
        );
        browse(&mut harness, step);
        start(&mut harness).send(vec![folder.clone()]).unwrap();
        harness.run_steps(3);
        let expected = if step == AddStep::Start {
            AddStep::Folder
        } else {
            step
        };
        assert!(
            matches!(&harness.state().form, Some(Form::Project { step,path,.. }) if *step==expected && Path::new(path)==folder)
        );
        assert!(harness.state().native_picker.is_none());
    }
    Ok(())
}

#[test]
fn a_pending_sheet_keeps_rendering_and_consumes_native_drag_and_cancel_events() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let previous = h.state().workspace.clone();
    browse(&mut h, AddStep::Start);
    let tx = start(&mut h);
    assert!(
        project(&h.ctx, false).is_none(),
        "only one sheet belongs to this window"
    );
    h.input_mut().dropped_files.push(egui::DroppedFile {
        path: Some(root.path().into()),
        ..Default::default()
    });
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    h.get_by_label("Add a project");
    assert!(h.state().native_picker.is_some());
    assert_eq!(h.state().workspace, previous);
    assert_eq!(h.state().projects.len(), 1);
    tx.send(Vec::new()).unwrap();
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().project_picker.is_none());
    h.get_by_label("Add a project");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().form.is_none());
    Ok(())
}

#[test]
fn a_project_sheet_cannot_populate_a_reopened_form() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    browse(&mut h, AddStep::Clone);
    let tx = start(&mut h);
    h.state_mut().open_project_step(AddStep::Clone);
    h.run_steps(4);
    tx.send(vec![root.path().into()]).unwrap();
    h.run_steps(4);
    assert!(matches!(&h.state().form,Some(Form::Project{path,..}) if path.is_empty()));
    assert!(h.state().project_picker.is_none());
    assert!(h.state().native_picker.is_none());
    Ok(())
}

#[test]
fn selecting_a_git_repo_adds_it_once_after_the_sheet_completes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("선택한 프로젝트");
    fs::create_dir(&repo)?;
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()?
            .success()
    );
    let mut h = window(root.path())?;
    browse(&mut h, AddStep::Start);
    let tx = start(&mut h);
    assert_eq!(h.state().projects.len(), 1);
    tx.send(vec![repo.clone()]).unwrap();
    h.run_steps(5);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.state().busy() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.step();
    }
    assert_eq!(h.state().projects.len(), 2);
    assert_eq!(
        h.state().workspace.as_ref().unwrap().canonicalize()?,
        repo.canonicalize()?
    );
    assert!(h.state().form.is_none());
    Ok(())
}

#[test]
fn the_import_picker_works_wherever_the_project_sidebar_is_visible() -> io::Result<()> {
    for (page, hide_sidebar) in [
        (Page::Tasks, false),
        (Page::Automations, false),
        (Page::Skills, false),
        (Page::Artifacts, false),
        (Page::Workbench, false),
        (Page::Tasks, true),
    ] {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        h.state_mut().skills.own.home = None;
        h.state_mut().settings.app_rail = page == Page::Workbench;
        h.state_mut().page = page;
        h.run_steps(3);
        h.get_by_label("Add project").click();
        h.run_steps(3);
        h.get_by_label("Import repositories from folder…").click();
        h.run_steps(2);
        let tx = start(&mut h);
        if hide_sidebar {
            // Switching back to the rail hides the project list on Tasks.
            h.state_mut().settings.app_rail = true;
            h.run_steps(2);
            assert!(h.query_by_label("Add project").is_none());
        }
        if page == Page::Workbench {
            // Another window beside it takes the room of the list.
            h.set_size(egui::vec2(500.0, 480.0));
            h.run_steps(3);
            assert!(!h.state().sidebar_open);
        }
        let folder = root.path().join("repositories");
        fs::create_dir(&folder)?;
        tx.send(vec![folder]).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().page, page);
        assert!(h.state().native_picker.is_none());
        assert_eq!(h.state().nested.is_some(), !hide_sidebar, "{page:?}");
        assert_eq!(
            h.query_by_label("Import repositories from folder")
                .is_some(),
            !hide_sidebar,
            "{page:?}"
        );
    }
    Ok(())
}

#[test]
fn a_markdown_sheet_keeps_the_invoking_group_and_rejects_another_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Browser], 0);
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    h.state_mut().benches.insert(path.clone(), tabs);
    h.run_steps(3);
    let note = path.join("notes.md");
    fs::write(&note, "# saved")?;
    markdown(&h.ctx, &path, true);
    start(&mut h).send(vec![note.clone()]).unwrap();
    h.run_steps(4);
    let tabs = &h.state().benches[&path];
    assert!(matches!(tabs.front(),Some(Tab::File(file)) if file == Path::new("notes.md")));
    assert!(tabs.in_group(tabs.front));
    markdown(&h.ctx, &path, false);
    let tx = start(&mut h);
    let other = root.path().join("second");
    fs::create_dir(&other)?;
    fs::write(other.join("notes.md"), "# other")?;
    let project = h.state().store.add(&other)?;
    h.state_mut().select_project(Some(project), None);
    tx.send(vec![note]).unwrap();
    h.run_steps(3);
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    assert!(h.state().error.is_none());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_markdown_preview_exports_the_text_shown_where_the_sheet_says() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    fs::write(path.join("notes.md"), "# saved")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("notes.md".into())?;
    explorer.documents[0].text = "# not saved".into();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::File("notes.md".into()));
    for preview in [false, true] {
        if preview {
            h.state_mut().previews.insert("notes.md".into());
        } else {
            h.state_mut().previews.remove(Path::new("notes.md"));
        }
        h.run_steps(3);
        h.get_by_label("More actions").click();
        h.run_steps(3);
        let item = h.query_by_label("Export as PDF");
        assert_eq!(item.is_some(), preview);
        if let Some(item) = item {
            item.click();
        } else {
            h.key_press(egui::Key::Escape);
        }
        h.run_steps(2);
    }
    assert!(slot(&h.ctx, |s| matches!(
        s,
        Slot::Requested(Request { target: Target::Pdf(source), kind: Kind::Save, .. })
            if source.text == "# not saved" && source.name() == "notes"
    )));
    // Cancelled, nothing is exported.
    start(&mut h).send(vec![]).unwrap();
    h.run_steps(2);
    assert!(h.state().pdf_export.is_none() && h.state().error.is_none());
    Ok(())
}

#[test]
fn a_field_claims_its_own_selection_once_and_hidden_fields_expire() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let first = Id::new("first");
    let other = Id::new("second");
    for visible in [true, false] {
        assert!(queue(
            &ctx,
            Target::Field(first),
            Kind::Files,
            rfd::AsyncFileDialog::new()
        ));
        let (tx, rx) = tokio::sync::oneshot::channel::<Paths>();
        let app = h.state_mut();
        app.start_picker(&ctx, |_, _| Ok(Box::pin(async move { rx.await.unwrap() })));
        app.poll_picker(&ctx);
        if visible {
            assert!(take(&ctx, first).is_none());
        }
        tx.send(vec!["a.png".into(), "b.jpg".into()]).unwrap();
        app.poll_picker(&ctx);
        assert!(take(&ctx, other).is_none());
        let expected = visible.then(|| vec![PathBuf::from("a.png"), PathBuf::from("b.jpg")]);
        assert_eq!(take(&ctx, first), expected);
        assert!(take(&ctx, first).is_none());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_frame_without_an_appkit_parent_never_falls_back_to_a_blocking_panel() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    browse(&mut h, AddStep::Start);
    let ctx = h.ctx.clone();
    let frame = eframe::Frame::_new_kittest();
    h.state_mut().present_picker(&ctx, &frame);
    assert!(
        h.state()
            .error
            .as_deref()
            .is_some_and(|error| error.contains("window is not ready"))
    );
    h.run_steps(3);
    assert!(h.state().native_picker.is_none());
    assert!(h.state().project_picker.is_none());
    h.get_by_label("Add a project");
    Ok(())
}
