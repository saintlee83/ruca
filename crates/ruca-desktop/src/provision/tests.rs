use super::*;
use crate::{AddStep, Form, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use std::time::Instant;

/// Draws until `done`.
pub(crate) fn until(h: &mut Harness<'_, Desktop>, done: impl Fn(&Desktop) -> bool) {
    let limit = Instant::now() + Duration::from_secs(60);
    while !done(h.state()) {
        assert!(Instant::now() < limit, "{:?}", h.state().error);
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

fn clone_form(h: &mut Harness<'_, Desktop>, parent: &str, url: &str) {
    h.state_mut().form = Some(Form::Project {
        step: AddStep::Clone,
        path: parent.into(),
        url: url.into(),
        name: String::new(),
    });
    h.run_steps(2);
    press(h, "Clone");
}

/// A click by the pointer: `click()` can miss a button in a dialog's row.
pub(super) fn press(h: &mut Harness<'_, Desktop>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    press_at(h, pos);
}

fn press_at(h: &mut Harness<'_, Desktop>, pos: egui::Pos2) {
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
}

#[test]
fn a_failed_clone_keeps_what_was_typed_and_says_why() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let typed = root.path().display().to_string();
    let missing = root.path().join("no-repository").display().to_string();
    clone_form(&mut h, &typed, &missing);
    until(&mut h, |app| app.provision.is_none());
    let app = h.state();
    assert!(
        matches!(&app.form, Some(Form::Project { step: AddStep::Clone, path, url, .. })
            if *path == typed && *url == missing)
    );
    let why = app.error.clone().unwrap();
    assert!(why.contains("Expected an existing local path"), "{why}");
    h.get_by_label("Clone");
    Ok(())
}

#[test]
fn a_clone_whose_folder_name_is_taken_asks_for_another() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(root.path().join("source"))
        .status()?;
    assert!(made.success());
    let parent = root.path().join("clones");
    std::fs::create_dir_all(parent.join("source"))?;
    std::fs::write(parent.join("source/mine"), "kept")?;
    let typed = parent.display().to_string();
    let source = root.path().join("source").display().to_string();
    clone_form(&mut h, &typed, &source);
    until(&mut h, |app| app.provision.is_none());
    let why = "“source” already exists in this folder, so this clone needs its own folder.";
    h.get_by_label(why);
    assert_eq!(h.state().error, None);
    let free = h.state().clone_folder.as_ref().unwrap().name.clone();
    assert!(!parent.join(&free).exists(), "{free}");
    assert_eq!(h.state().projects.len(), 1);
    // Another address or parent folder has its own usual name.
    let retype = |h: &mut Harness<'_, Desktop>, to: &str| {
        if let Some(Form::Project { url, .. }) = &mut h.state_mut().form {
            *url = to.into();
        }
        h.run_steps(2);
    };
    retype(&mut h, "https://example.invalid/other.git");
    assert!(h.query_by_label(why).is_none());
    retype(&mut h, &source);
    h.get_by_label(why);
    // Without a name there is nothing to try.
    h.state_mut().clone_folder.as_mut().unwrap().name = " ".into();
    h.run_steps(2);
    press(&mut h, "Clone");
    assert!(h.state().provision.is_none());
    h.state_mut().clone_folder.as_mut().unwrap().name = "다른 이름".into();
    h.run_steps(2);
    press(&mut h, "Clone");
    until(&mut h, |app| app.provision.is_none());
    until(&mut h, |app| app.projects.len() == 2);
    assert!(h.state().form.is_none());
    assert_eq!(h.state().project.as_ref().unwrap().name, "다른 이름");
    assert!(parent.join("다른 이름/.git").exists());
    assert_eq!(std::fs::read_to_string(parent.join("source/mine"))?, "kept");
    // The next time the dialog is opened, nothing of it is left.
    h.state_mut().open_project_step(AddStep::Clone);
    assert!(h.state().clone_folder.is_none());
    Ok(())
}

#[test]
fn a_typed_folder_starts_at_the_home_folder_or_the_top() -> io::Result<()> {
    let home = std::env::home_dir().unwrap();
    assert_eq!(expand_home(" ~/code/app "), home.join("code/app"));
    assert_eq!(expand_home("~"), home);
    assert_eq!(expand_home("~other/app"), PathBuf::from("~other/app"));
    assert!(typed_folder("~other/app").is_err());

    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = &h.state().projects[0];
    assert_eq!(typed_destination(project, " "), None);
    assert_eq!(typed_destination(project, "~/w"), Some(home.join("w")));
    assert_eq!(
        typed_destination(project, "trees/topic"),
        Some(project.path.join("trees/topic"))
    );
    let source = root.path().join("project").display().to_string();
    clone_form(&mut h, "no/such/parent", &source);
    until(&mut h, |app| app.provision.is_none());
    let why = h.state().error.clone().unwrap();
    assert!(why.contains("no/such/parent is not a whole path"), "{why}");
    Ok(())
}

/// On Windows the Git that is stopped can leave a helper behind, which holds the folder.
#[cfg(unix)]
mod cancelled {
    use super::*;
    use std::{fs, net::TcpListener, path::Path};

    /// A server that takes a connection and never answers, and a repository's URL on it.
    fn silent() -> io::Result<(TcpListener, String)> {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("https://{}/demo.git", server.local_addr()?);
        Ok((server, url))
    }

    fn entries(folder: &Path) -> Vec<String> {
        fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn quitting_during_a_clone_leaves_no_hidden_folder() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let parent = root.path().join("clones");
        fs::create_dir(&parent)?;
        let (_server, url) = silent()?;
        let ctx = h.ctx.clone();
        h.state_mut()
            .start_provision(&ctx, parent.display().to_string(), String::new(), url);
        until(&mut h, |_| !entries(&parent).is_empty());
        h.state().end_provision();
        assert_eq!(entries(&parent), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_clone_is_cancelled_from_its_dialog() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let parent = root.path().join("clones");
        fs::create_dir(&parent)?;
        let (_server, url) = silent()?;
        for button in ["Cancel", "Back"] {
            clone_form(&mut h, &parent.display().to_string(), &url);
            until(&mut h, |_| !entries(&parent).is_empty());
            h.get_by_label("Cloning…");
            h.get_by_label("Connecting 0%");
            let progress = h.state().provision.as_ref().unwrap().progress.clone();
            *progress.unwrap().lock().unwrap() = Some(CloneProgress {
                phase: "Receiving objects",
                percent: 45,
            });
            h.run_steps(1);
            h.get_by_label("Receiving objects 45%");
            // A click beside the dialog keeps the clone.
            press_at(&mut h, egui::pos2(5.0, 795.0));
            assert!(h.state().form.is_some());
            press(&mut h, button);
            until(&mut h, |app| app.provision.is_none());
            assert_eq!(entries(&parent), Vec::<String>::new());
            assert_eq!(h.state().error, None);
            assert_eq!(h.state().form.is_some(), button == "Back");
        }
        assert_eq!(h.state().projects.len(), 1);
        Ok(())
    }
}
