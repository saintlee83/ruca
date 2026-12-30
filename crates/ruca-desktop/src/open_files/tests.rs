use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use std::time::{Duration, Instant};

fn launch(h: &mut Harness<'_, Desktop>, file: &Path) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_launched(&ctx, Open::Path(file.to_owned()));
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().file_launched.is_some() && Instant::now() < until {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

fn front(h: &Harness<'_, Desktop>) -> Option<PathBuf> {
    match h.state().front_tab() {
        Some(crate::Tab::File(path)) => Some(path.clone()),
        _ => None,
    }
}

#[test]
fn a_file_opens_in_its_innermost_workspace_and_adds_no_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    let mut h = crate::tests::window(&root)?;
    let project = root.join("project");
    let inner = project.join("inner");
    fs::create_dir_all(inner.join("docs"))?;
    fs::write(inner.join("docs/plan.md"), "# Plan")?;
    fs::write(root.join("loose.md"), "# Loose")?;
    let app = h.state_mut();
    app.store
        .add_as(&inner, ruca_workspace::ProjectKind::Folder)?;
    app.projects = app.store.list()?;
    app.page = Page::Settings;

    launch(&mut h, &project.join("notes"));
    assert_eq!(h.state().workspace.as_ref(), Some(&project));
    assert_eq!(front(&h), Some("notes".into()));
    assert_eq!(h.state().page, Page::Workbench);

    // Unsaved work in the workspace in front is settled before another one opens.
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push('!');
    launch(&mut h, &inner.join("docs/plan.md"));
    assert_eq!(h.state().workspace.as_ref(), Some(&project));
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert_eq!(h.state().workspace.as_ref(), Some(&inner));
    assert_eq!(front(&h), Some("docs/plan.md".into()));

    launch(&mut h, &root.join("loose.md"));
    h.get_by_label("Floating workspace");
    h.get_by_label("loose.md");
    assert_eq!(front(&h), Some("docs/plan.md".into()));
    fs::write(root.join("other.rs"), "text")?;
    for (file, why) in [
        ("other.rs", "Choose a regular Markdown"),
        ("missing.md", "Failed to open the file missing.md."),
    ] {
        launch(&mut h, &root.join(file));
        let error = h.state_mut().error.take().unwrap_or_default();
        assert!(error.contains(why), "{error}");
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&inner));
    assert_eq!(h.state().store.list()?.len(), 2);

    // A folder whose disk was too slow to say at once that it is one.
    fs::create_dir(root.join("late"))?;
    let ctx = h.ctx.clone();
    h.state_mut().open_file(&ctx, root.join("late"));
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().store.list()?.len() < 3 {
        assert!(Instant::now() < until, "{:?}", h.state().error);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_a_regular_file_is_opened() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("project");
    fs::create_dir(&folder)?;
    let store = Store::new(temp.path().join("state"));
    store.add(&folder)?;
    let socket = folder.join("notes.md");
    let _bound = std::os::unix::net::UnixListener::bind(&socket)?;
    let error = find(&store, &socket).err().expect("a socket is refused");
    assert_eq!(error.to_string(), "It is not a regular file.");
    // A link that leaves the workspace leads to a file in none.
    fs::write(temp.path().join("secret.md"), "")?;
    let link = folder.join("link.md");
    std::os::unix::fs::symlink(temp.path().join("secret.md"), &link)?;
    assert!(find(&store, &link).is_err());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_delegate_without_the_method_learns_to_take_files_and_links() {
    use objc2::{AnyThread, ClassType, define_class, msg_send, rc::Retained, runtime::NSObject};
    use objc2_foundation::{NSArray, NSURL, ns_string};
    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and this type has no state.
        #[unsafe(super = NSObject)]
        struct RucaTestDelegate;
    );
    mac::accept_files(RucaTestDelegate::class());
    let file = NSURL::from_file_path("/tmp/a b.md").unwrap();
    let link = NSURL::URLWithString(ns_string!("https://example.invalid/c.md")).unwrap();
    let bot = NSURL::URLWithString(ns_string!("ruca://pair?code=x")).unwrap();
    let urls = NSArray::from_retained_slice(&[link, file, bot]);
    // SAFETY: The method takes an application, which it does not use, and an array of URLs.
    unsafe {
        let delegate: Retained<RucaTestDelegate> = msg_send![RucaTestDelegate::alloc(), init];
        let _: () = msg_send![&delegate, application: &*delegate, openURLs: &*urls];
    }
    let ctx = egui::Context::default();
    assert_eq!(mac::next(&ctx), Some(Open::Path("/tmp/a b.md".into())));
    assert_eq!(mac::next(&ctx), Some(Open::Link(Link::Refused)));
    assert_eq!(mac::next(&ctx), None);
}

#[cfg(unix)]
#[test]
fn a_file_is_not_said_to_be_in_no_workspace_while_a_disk_does_not_answer() -> io::Result<()> {
    use crate::reach::tests::{Away, profile, quickly};
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let away = Away::new(&root.path().join("beta"))?;
    let look = |file: &str| quickly(|| find(&store, &root.path().join(file)));
    let refused = look("beta/notes").err().unwrap();
    assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
    assert!(look("alpha/notes")?.workspace.ends_with("alpha"));
    away.end()
}
