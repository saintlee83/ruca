use crate::{
    Desktop, Store,
    split::Split,
    state::{SavedTab, SavedTabs},
};
use ruca_sessions::Uuid;
use rusqlite::Connection;
use std::{
    fs::{self, File},
    io,
    path::Path,
};

pub(crate) struct Running {
    pub id: Uuid,
    pub db: Connection,
    _worker: File,
}

impl Running {
    // Publish a real record without executing a worker, then hold its lock.
    pub(crate) fn start(app: &Desktop, cwd: &Path) -> io::Result<Self> {
        Self::record(app, cwd, None)
    }

    fn record(app: &Desktop, cwd: &Path, workspace: Option<&Path>) -> io::Result<Self> {
        let before = app.sessions.list()?;
        let start = match workspace {
            Some(root) => app.sessions.start_for_desktop(root, cwd, &[], &[], cwd),
            None => app.sessions.start(cwd, &[], cwd),
        };
        assert!(start.is_err());
        let id = app
            .sessions
            .list()?
            .into_iter()
            .find(|s| !before.iter().any(|old| old.id == s.id))
            .unwrap()
            .id;
        let dir = app
            .store
            .profile_dir()
            .join("sessions")
            .join(id.to_string());
        let worker = File::options()
            .read(true)
            .write(true)
            .open(dir.join("owner.lock"))?;
        worker.lock()?;
        let db = Connection::open(dir.join("session.sqlite3")).unwrap();
        db.execute("UPDATE session SET state='running', stop=0, error=NULL", [])
            .unwrap();
        Ok(Self {
            id,
            db,
            _worker: worker,
        })
    }

    pub(crate) fn stopped(&self) -> bool {
        self.db
            .query_row("SELECT stop FROM session", [], |r| r.get(0))
            .unwrap()
    }
}

fn ids(app: &Desktop, path: &Path) -> Vec<Uuid> {
    app.benches[path]
        .terminals()
        .flat_map(|s| s.leaves())
        .map(|t| t.id())
        .collect()
}

#[test]
fn a_split_started_in_another_workspace_is_not_attached_or_stopped_there() -> io::Result<()> {
    for other_first in [true, false] {
        // Both strips can be open before either was read.
        for (duplicate, at_once) in [(false, false), (true, false), (false, true), (true, true)] {
            let temp = tempfile::tempdir()?;
            let root = ruca_workspace::canonical_path(temp.path())?;
            let home = root.join("desktop");
            // Put the incidental cwd first in the saved map.
            let a = root.join("z-source");
            let b = root.join("a-other");
            fs::create_dir(&a)?;
            fs::create_dir(&b)?;
            let mut app = Desktop::new(Store::new(home.clone()))?;
            let parent = Running::start(&app, &a)?;
            let child = Running::start(&app, &b)?;
            child
                .db
                .execute_batch("ALTER TABLE session DROP COLUMN desktop_workspace")
                .unwrap();
            let own = Running::start(&app, &b)?;
            let (shape, _) = Split::Leaf(parent.id).insert(&|_| true, false, child.id);
            app.saved.workspaces.insert(
                a.to_str().unwrap().into(),
                SavedTabs {
                    tabs: vec![SavedTab::Terminal(shape)],
                    ..Default::default()
                },
            );
            if duplicate {
                app.saved.workspaces.insert(
                    b.to_str().unwrap().into(),
                    SavedTabs {
                        tabs: vec![SavedTab::Terminal(Split::Leaf(child.id))],
                        ..Default::default()
                    },
                );
            }
            app.reader = at_once.then(Default::default);
            for path in if other_first { [&b, &a] } else { [&a, &b] } {
                app.restore_sessions(path)?;
            }
            app.fill_all_now();
            assert_eq!(ids(&app, &a), [parent.id, child.id]);
            assert_eq!(
                ids(&app, &b),
                [own.id],
                "other first={other_first}, old duplicate={duplicate}"
            );
            app.save_state(&eframe::egui::Context::default());
            drop(app);
            let mut app = Desktop::new(Store::new(home))?;
            app.restore_sessions(&b)?;
            app.restore_sessions(&a)?;
            assert_eq!(ids(&app, &a), [parent.id, child.id]);
            assert_eq!(ids(&app, &b), [own.id]);
            app.sleep_workspace(&b);
            assert!(own.stopped());
            assert!(!child.stopped() && !parent.stopped());
        }
    }
    Ok(())
}

#[test]
fn a_new_desktop_pane_has_an_owner_even_before_the_first_layout_save() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    let a = root.join("프로젝트 A");
    let b = root.join("project B");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let home = root.join("desktop");
    let mut app = Desktop::new(Store::new(home.clone()))?;
    let pane = Running::record(&app, &b, Some(&a))?;
    let cli = Running::start(&app, &b)?;
    // History and restore use the same ownership decision. The CLI and
    // worker APIs must still see the actual process directory.
    let known = app.sessions.list()?;
    assert_eq!(known.len(), 2);
    for info in &known {
        assert_eq!(info.cwd, b.canonicalize()?);
        assert!(
            !serde_json::to_value(info)?
                .to_string()
                .contains("프로젝트 A")
        );
    }
    let history = |app: &Desktop, workspace: &Path| -> io::Result<Vec<Uuid>> {
        Ok(app
            .terminal_owners()
            .in_workspace(&app.sessions, workspace)?
            .into_iter()
            .map(|i| i.id)
            .collect())
    };
    assert_eq!(history(&app, &a)?, [pane.id]);
    assert_eq!(history(&app, &b)?, [cli.id]);
    app.restore_sessions(&b)?;
    assert_eq!(ids(&app, &b), [cli.id]);
    drop(app);
    let mut app = Desktop::new(Store::new(home))?;
    // Even an old accidental copy in the wrong strip cannot override the
    // recorded owner or attach the same session twice.
    app.saved.workspaces.insert(
        b.to_str().unwrap().into(),
        SavedTabs {
            tabs: vec![SavedTab::Terminal(Split::Leaf(pane.id))],
            ..Default::default()
        },
    );
    app.restore_sessions(&b)?;
    app.restore_sessions(&a)?;
    assert_eq!(ids(&app, &b), [cli.id]);
    assert_eq!(ids(&app, &a), [pane.id]);
    let visible = app.benches[&a].terminals().next().unwrap().focused();
    assert_eq!(visible.startup_cwd(), b.canonicalize()?);
    app.sleep_workspace(&b);
    assert!(!pane.stopped());
    assert!(cli.stopped());
    Ok(())
}

#[test]
fn an_open_legacy_pane_wins_before_another_workspace_restores() -> io::Result<()> {
    use crate::{
        tabs::{Tab, Tabs},
        terminal::Terminal,
    };
    let tmp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(tmp.path())?;
    let a = root.join("one");
    let b = root.join("two");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let mut app = Desktop::new(Store::new(root.join("desktop")))?;
    let original = Running::start(&app, &b)?;
    let pane = Terminal::attach(app.sessions.open(original.id)?)?;
    app.benches.insert(
        a.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
    );
    app.restore_sessions(&b)?;
    assert!(ids(&app, &b).is_empty());
    assert_eq!(ids(&app, &a), [original.id]);
    app.sleep_workspace(&b);
    assert!(!original.stopped());
    Ok(())
}

#[test]
fn a_missing_launch_directory_does_not_claim_a_detached_legacy_pane() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    let a = root.join("a-source");
    let b = root.join("z-launch");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let mut app = Desktop::new(Store::new(root.join("desktop")))?;
    let original = Running::start(&app, &b)?;
    for path in [&a, &b] {
        app.saved.workspaces.insert(
            path.to_str().unwrap().into(),
            SavedTabs {
                tabs: vec![SavedTab::Terminal(Split::Leaf(original.id))],
                ..Default::default()
            },
        );
    }
    fs::remove_dir(&b)?;
    app.restore_sessions(&a)?;
    assert_eq!(ids(&app, &a), [original.id]);
    Ok(())
}

#[test]
fn a_pane_saved_in_two_strips_goes_to_the_same_one_whichever_opens_first() -> io::Result<()> {
    for turned in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let [a, b, launch] = ["a", "b", "launch"].map(|name| root.join(name));
        for path in [&a, &b, &launch] {
            fs::create_dir(path)?;
        }
        let mut app = Desktop::new(Store::new(root.join("desktop")))?;
        app.reader = Some(Default::default());
        let pane = Running::start(&app, &launch)?;
        for path in [&a, &b] {
            app.saved.workspaces.insert(
                path.to_str().unwrap().into(),
                SavedTabs {
                    tabs: vec![SavedTab::Terminal(Split::Leaf(pane.id))],
                    ..Default::default()
                },
            );
        }
        // Neither was read before the other opens.
        for path in if turned { [&b, &a] } else { [&a, &b] } {
            app.restore_sessions(path)?;
        }
        app.fill_all_now();
        assert_eq!((ids(&app, &a), ids(&app, &b)), (vec![], vec![pane.id]));
    }
    Ok(())
}

#[test]
fn closing_a_legacy_split_never_gives_its_child_to_a_stale_saved_copy() -> io::Result<()> {
    for (other_first, reopen) in [(false, false), (true, false), (true, true), (false, true)] {
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let a = root.join("original");
        let b = root.join("incidental");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        let profile = root.join("profile");
        let mut app = Desktop::new(Store::new(profile.clone()))?;
        let first = Running::start(&app, &a)?;
        let child = Running::start(&app, &b)?;
        let (split, _) = Split::Leaf(first.id).insert(&|_| true, false, child.id);
        for (path, shape) in [(&a, split), (&b, Split::Leaf(child.id))] {
            app.saved.workspaces.insert(
                path.to_str().unwrap().into(),
                SavedTabs {
                    tabs: vec![SavedTab::Terminal(shape)],
                    ..Default::default()
                },
            );
        }
        if other_first {
            app.restore_sessions(&b)?;
        }
        app.restore_sessions(&a)?;
        assert_eq!(ids(&app, &a), [first.id, child.id]);
        app.sleep_workspace(&a);
        assert!(child.stopped());
        child
            .db
            .execute("UPDATE session SET state='stopped'", [])
            .unwrap();
        if reopen {
            app.save_state(&eframe::egui::Context::default());
            drop(app);
            app = Desktop::new(Store::new(profile))?;
        }
        app.restore_sessions(&b)?;
        assert!(ids(&app, &b).is_empty(), "stale tab after restart={reopen}");
        assert!(
            app.terminal_owners()
                .in_workspace(&app.sessions, &b)?
                .is_empty()
        );
        assert!(
            app.terminal_owners()
                .in_workspace(&app.sessions, &a)?
                .iter()
                .any(|row| row.id == child.id)
        );
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn saving_the_catalog_strip_keeps_an_independent_verbatim_layout() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let key = ruca_workspace::canonical_path(&root)?;
    if key == root {
        return Ok(());
    }
    let mut app = Desktop::new(Store::new(root.join("profile")))?;
    let catalog = SavedTabs {
        tabs: vec![SavedTab::Chat],
        ..Default::default()
    };
    let alternate = SavedTabs {
        tabs: vec![SavedTab::File("kept.rs".into()), SavedTab::Browser],
        front: 1,
        ..Default::default()
    };
    app.saved
        .workspaces
        .insert(key.to_str().unwrap().into(), catalog);
    app.saved
        .workspaces
        .insert(root.to_str().unwrap().into(), alternate.clone());
    app.restore_sessions(&key)?;
    let snapshot = app.snapshot(&eframe::egui::Context::default());
    assert_eq!(snapshot.workspaces.len(), 2);
    assert!(snapshot.workspace_tabs(&root) == Some(&alternate));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_redirected_workspace_cannot_publish_a_pane_under_its_replacement() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let a = root.join("a");
    let b = root.join("b");
    let cwd = root.join("current");
    for path in [&a, &b, &cwd] {
        fs::create_dir(path)?;
    }
    let mut app = Desktop::new(Store::new(root.join("desktop")))?;
    fs::rename(&a, root.join("moved"))?;
    std::os::unix::fs::symlink(&b, &a)?;
    assert!(
        app.sessions
            .start_for_desktop(&a, &cwd, &[], &[], &cwd)
            .is_err()
    );
    assert!(app.sessions.list()?.is_empty());
    let original = Running::start(&app, &b)?;
    assert!(app.restore_sessions(&a).is_err());
    app.restore_sessions(&b)?;
    assert_eq!(ids(&app, &b), [original.id]);
    Ok(())
}

#[cfg(windows)]
#[test]
fn an_unregistered_folder_recognizes_its_verbatim_path_without_duplicate_tabs() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let folder = root.join("from-chat");
    fs::create_dir(&folder)?;
    let key = ruca_workspace::canonical_path(&folder)?;
    let mut app = Desktop::new(Store::new(root.join("desktop")))?;
    let original = Running::record(&app, &folder, Some(&folder))?;
    app.restore_sessions(&folder)?;
    assert_eq!(ids(&app, &folder), [original.id]);
    if key != folder {
        app.restore_sessions(&key)?;
        assert!(ids(&app, &key).is_empty());
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_verbatim_saved_layout_restores_as_one_split_under_the_catalog_spelling() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().canonicalize()?.join("from-chat");
    fs::create_dir(&folder)?;
    let key = ruca_workspace::canonical_path(&folder)?;
    let profile = temp.path().join("desktop");
    let mut app = Desktop::new(Store::new(profile.clone()))?;
    let first = Running::record(&app, &folder, Some(&folder))?;
    let child = Running::record(&app, &folder, Some(&folder))?;
    let (split, _) = Split::Leaf(first.id).insert(&|_| true, true, child.id);
    app.saved.workspaces.insert(
        folder.to_str().unwrap().into(),
        SavedTabs {
            tabs: vec![SavedTab::Chat, SavedTab::Terminal(split)],
            front: 1,
            group: vec![first.id.to_string()],
            active_panes: [(child.id, true)].into(),
            ..Default::default()
        },
    );
    app.restore_sessions(&key)?;
    let tabs = &app.benches[&key];
    assert_eq!(tabs.front, 1);
    assert!(tabs.in_group(1));
    assert_eq!(tabs.terminals().count(), 1);
    assert_eq!(tabs.terminals().next().unwrap().focused().id(), child.id);
    app.save_state(&eframe::egui::Context::default());
    drop(app);
    let mut app = Desktop::new(Store::new(profile))?;
    assert_eq!(app.saved.workspaces.len(), 1);
    app.restore_sessions(&folder)?;
    assert_eq!(app.benches[&folder].terminals().count(), 1);
    Ok(())
}
