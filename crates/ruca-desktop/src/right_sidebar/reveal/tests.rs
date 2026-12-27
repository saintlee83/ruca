use super::super::put_back::tests::{Window, window};
use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::fs;

fn show(h: &mut Window, workspace: &Path, file: &str) {
    let ctx = h.ctx.clone();
    h.state_mut().show_in_explorer(&ctx, workspace, file.into());
    h.run_steps(2);
    crate::tests::tree_read(h);
    h.run_steps(2);
}

fn told(h: &Window, text: &str) -> bool {
    h.query_by_label_contains(text).is_some()
}

#[test]
fn a_changed_file_is_shown_in_the_explorer_though_another_is_in_front() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    // The tree is longer than the window, with the file in front at its top.
    for n in 0..90 {
        fs::write(dir.join(format!("p{n:02}")), "")?;
    }
    fs::create_dir_all(dir.join("a/deep"))?;
    fs::write(dir.join("a/first.md"), "")?;
    fs::write(dir.join("zebra.md"), "")?;
    let at = h.state().workspace.clone().unwrap();
    // The explorer is not there to show the file when it comes to the front.
    h.state_mut().activity = Activity::SourceControl;
    h.state_mut().next = Some(Navigation::File("a/first.md".into()));
    h.run_steps(3);
    let tabs = &h.state().benches[&at];
    assert!(matches!(tabs.front(), Some(Tab::File(path)) if path == Path::new("a/first.md")));
    let ctx = h.ctx.clone();
    h.state_mut().explorer.as_mut().unwrap().refresh();
    h.state_mut().right_sidebar_open = false;
    // The menu belongs to a workspace that is not open any more.
    let other = root.path().join("other");
    h.state_mut()
        .show_in_explorer(&ctx, &other, "zebra.md".into());
    h.run_steps(2);
    assert!(!h.state().right_sidebar_open);
    show(&mut h, &at, "zebra.md");
    h.run_steps(20);
    let app = h.state();
    assert!(app.right_sidebar_open && app.activity == Activity::Explorer);
    assert_eq!(app.tree_selection, [PathBuf::from("zebra.md")]);
    assert!(app.tree_sought.is_none());
    let row = h.query_by_label("zebra.md").map(|row| row.rect());
    assert!(row.is_some_and(|row| row.height() > 10.0), "{row:?}");
    assert!(!told(&h, "is not"));
    Ok(())
}

#[test]
fn of_a_deleted_file_the_folder_it_was_in_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let at = h.state().workspace.clone().unwrap();
    show(&mut h, &at, "docs/old/part/gone.md");
    assert_eq!(h.state().tree_selection, [PathBuf::from("docs")]);
    let gone = Path::new("docs/old/part/gone.md").display();
    assert!(told(
        &h,
        &format!("{gone} is not in the workspace now. This is docs.")
    ));
    // Nothing is left of its folders: what was selected stays.
    show(&mut h, &at, "lost.md");
    assert_eq!(h.state().tree_selection, [PathBuf::from("docs")]);
    assert!(told(&h, "lost.md is not in the workspace now."));
    // One that the list leaves out is not silently missing.
    fs::write(dir.join(".secret"), "x")?;
    h.state_mut().settings.show_dotfiles = false;
    show(&mut h, &at, ".secret");
    assert!(told(&h, ".secret is not listed here."));
    Ok(())
}

#[test]
fn the_menu_names_ruca_s_explorer_and_the_system_s_apart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("here"), "")?;
    let at = root.path().to_owned();
    let mut h = Harness::builder().build_ui_state(
        move |ui, (file, asked): &mut (&str, bool)| {
            *asked |= crate::review::file::path_menu(ui, &at, file);
        },
        ("here", false),
    );
    h.run_steps(2);
    let off = |h: &Harness<'_, (&str, bool)>| {
        let node = h.get_by_label(crate::sidebar::REVEAL);
        node.accesskit_node().is_disabled()
    };
    assert!(!off(&h) && crate::sidebar::REVEAL != "Open in File Explorer");
    // Deleted: only Ruca's own has something to show.
    h.state_mut().0 = "gone";
    h.run_steps(2);
    assert!(off(&h) && !h.state().1);
    h.get_by_label("Open in File Explorer").click();
    h.run_steps(2);
    assert!(h.state().1);
    Ok(())
}
