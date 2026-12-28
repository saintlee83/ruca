use super::*;
use crate::{explorer::Explorer, provision, tests::window};
use egui_kittest::kittest::Queryable;
use std::fs;

const WHERE: &str = "System Settings → Privacy & Security → Files & Folders";

#[test]
fn only_places_with_a_switch_of_their_own_are_named() {
    let home = Path::new("/Users/me");
    for (folder, named) in [
        ("/Users/me/Documents", Some("your Documents folder")),
        ("/Users/me/Desktop/a/b", Some("your Desktop folder")),
        ("/Users/me/Downloads/a", Some("your Downloads folder")),
        ("/Volumes/Backup/a", Some("the disk Backup")),
        ("/Volumes", None),
        ("/Users/me/Documents2", None),
        ("/Users/me/Library/Mail", None),
        ("/Users/you/Documents", None),
    ] {
        assert_eq!(place(Path::new(folder), home).as_deref(), named, "{folder}");
    }
}

#[cfg(unix)]
#[test]
fn a_place_is_known_by_where_it_really_is() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let (home, link) = (root.path().join("me"), root.path().join("home"));
    fs::create_dir_all(home.join("Documents/project"))?;
    symlink(&home, &link)?;
    symlink(home.join("Documents/project"), home.join("work"))?;
    fs::create_dir(home.join("elsewhere"))?;
    symlink(home.join("elsewhere"), home.join("Desktop"))?;
    for (folder, named) in [
        ("Documents/project", Some("your Documents folder")),
        ("work", Some("your Documents folder")),
        // It only has the name.
        ("Desktop", None),
    ] {
        for (folder, home) in [(home.join(folder), &link), (link.join(folder), &home)] {
            let place = place(&real(&folder), &real(home));
            assert_eq!(place.as_deref(), named, "{}", folder.display());
        }
    }
    Ok(())
}

#[test]
fn an_error_of_another_kind_stays_as_it_is() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // As a file without write permission gives it, in a folder that can be read.
    let denied = || io::Error::new(ErrorKind::PermissionDenied, "This file is read-only.");
    let said = explain(root.path(), denied()).to_string();
    assert_eq!(said, "This file is read-only.");
    assert!(!is(&io::Error::from_raw_os_error(13)));
    stand_in::refuse(root.path());
    let said = explain(root.path(), denied());
    assert!(said.to_string().contains(WHERE), "{said}");
    assert_eq!(said.kind(), ErrorKind::PermissionDenied);
    assert!(is(&said) && !is(&denied()));
    // A disk that does not answer is waited for, which goes by the kind.
    let slow = explain(root.path(), reach::no_answer(root.path()));
    assert_eq!(slow.kind(), ErrorKind::TimedOut);
    Ok(())
}

#[test]
fn a_refused_folder_says_so_when_it_is_added_and_on_its_card() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("refused");
    fs::create_dir(&folder)?;
    stand_in::refuse(&folder);
    let ctx = h.ctx.clone();
    h.state_mut().add_project(&ctx, folder.clone());
    provision::tests::until(&mut h, |app| app.adding.jobs.is_empty());
    let error = h.state_mut().error.take().unwrap_or_default();
    assert!(error.contains(WHERE), "{error}");
    assert!(h.state().projects.iter().all(|p| p.name != "refused"));

    // One that is a project already, and that Git fails in.
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&folder)
        .status()?;
    assert!(made.success());
    let store = h.state().store.clone();
    let project = store.add_as(&folder, ruca_workspace::ProjectKind::Git)?;
    fs::rename(folder.join(".git"), root.path().join("hidden"))?;
    let app = h.state_mut();
    app.projects = store.list()?;
    app.listings_stale = true;
    let path = project.path.clone();
    provision::tests::until(&mut h, |app| {
        app.listings
            .get(&path)
            .is_some_and(|row| row.failed.is_some())
    });
    let failed = h.state().listings[&path].failed.clone().unwrap_or_default();
    assert!(failed.contains(WHERE), "{failed}");
    Ok(())
}

#[test]
fn a_typed_folder_that_is_refused_is_not_asked_about_as_one_without_git() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    assert!(provision::asks_about(root.path()));
    stand_in::refuse(root.path());
    assert!(!provision::asks_about(root.path()));
    Ok(())
}

#[test]
fn a_file_and_the_tree_of_a_refused_folder_say_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("note"), "text")?;
    fs::create_dir(root.path().join("inner"))?;
    let mut explorer = Explorer::open(root.path())?;
    explorer.preview("note".into())?;
    explorer.documents[0].text = "typed".into();
    let gone = |explorer: &mut Explorer| {
        [
            explorer.preview("gone".into()).unwrap_err(),
            explorer.picture(Path::new("gone.png")).unwrap_err(),
        ]
    };
    for error in gone(&mut explorer) {
        assert!(!error.to_string().contains(WHERE), "{error}");
    }
    stand_in::refuse(root.path());
    for error in gone(&mut explorer) {
        assert!(error.to_string().contains(WHERE), "{error}");
    }
    // It is neither written nor lost.
    fs::remove_file(root.path().join("note"))?;
    for error in [
        explorer.save(false, None, None).unwrap_err(),
        explorer.check_save().unwrap_err(),
    ] {
        assert!(error.to_string().contains(WHERE), "{error}");
    }
    assert_eq!(&*explorer.documents[0].text, "typed");

    explorer.toggle(Path::new("inner"));
    fs::remove_dir(root.path().join("inner"))?;
    let _ = explorer.settle();
    let failed = &explorer.failed[Path::new("inner")];
    assert!(failed.contains(WHERE), "{failed}");
    Ok(())
}

#[test]
fn unsaved_text_of_a_refused_folder_is_not_taken_for_that_of_a_deleted_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("note");
    fs::write(&file, "text")?;
    let mut explorer = Explorer::open(root.path())?;
    explorer.preview("note".into())?;
    explorer.documents[0].text = "typed".into();
    let kept = explorer.documents[0].keep(root.path(), "one".into(), vec![]);
    explorer.documents.clear();
    explorer.expect_kept("note".into(), std::sync::Arc::new(kept.unwrap()));
    stand_in::refuse(root.path());
    fs::remove_file(&file)?;
    assert!(is(&explorer.preview("note".into()).unwrap_err()));
    // It waits with its text, and opens over the file once that is allowed.
    assert!(explorer.documents.is_empty() && explorer.kept_of(Path::new("note")).is_some());
    stand_in::allow(root.path());
    fs::write(&file, "text")?;
    explorer.preview("note".into())?;
    let doc = &explorer.documents[0];
    assert!(&*doc.text == "typed" && doc.dirty() && !doc.stale);
    Ok(())
}

#[test]
fn a_workspace_that_is_refused_says_so_when_it_opens() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("away");
    stand_in::refuse(&folder);
    h.state_mut().open_workspace(folder, None);
    h.run_steps(2);
    assert!(h.state().explorer.is_none());
    h.get_by_label_contains(WHERE);
    Ok(())
}
