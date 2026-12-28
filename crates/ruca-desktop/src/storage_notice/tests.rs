use super::*;
use crate::{Store, state::Settings};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io};

fn space(total: u64, available: u64) -> DiskSpace {
    DiskSpace { available, total }
}

#[test]
fn choose_the_lower_of_ten_gib_and_five_percent_without_overflow() {
    for (total, limit) in [
        (100 * GIB, 5 * GIB),
        (200 * GIB, 10 * GIB),
        (4000 * GIB, 10 * GIB),
        (u64::MAX, 10 * GIB),
    ] {
        assert!(!low(space(total, limit)));
        assert!(low(space(total, limit - 1)));
        assert!(!low(space(total, total)));
    }
    assert!(!low(space(0, 0)));
    assert!(low(space(21, 1)));
    assert_eq!(amount(0), "Less than 1 MiB");
    assert_eq!(amount(12 * 1024 * 1024), "12 MiB");
    assert_eq!(amount(3 * GIB / 2), "1.5 GiB");
}

#[test]
fn primary_and_linked_checkouts_are_checked_independently_of_the_new_workspace_location()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(temp.path().join("profile")))?;
    let path = temp.path().join("primary");
    let linked = temp.path().join("linked");
    let elsewhere = temp.path().join("new-workspaces");
    let other = temp.path().join("other");
    let project = |path: &Path| ruca_workspace::Project {
        path: path.to_owned(),
        name: "sample".into(),
        kind: ProjectKind::Git,
    };
    app.projects = vec![project(&path), project(&other)];
    app.project = Some(project(&path));
    app.settings.workspace_directory = elsewhere.display().to_string();
    app.workspaces = [(&path, true), (&linked, false)]
        .into_iter()
        .map(|(path, is_main)| ruca_workspace::Workspace {
            path: path.clone(),
            is_main,
            branch: None,
            head: None,
        })
        .collect();
    let roots = app.disk_roots();
    assert_eq!(
        roots,
        BTreeSet::from([path.clone(), linked, elsewhere, other])
    );
    let reading = first_low(&roots, Instant::now(), |root| {
        Some(space(500 * GIB, if root == path { GIB } else { 100 * GIB }))
    })
    .unwrap();
    assert_eq!(reading.at, path);
    app.settings.workspace_directory = "~/w".into();
    let home = std::env::home_dir().unwrap();
    assert!(app.disk_roots().contains(&home.join("w")));
    Ok(())
}

#[test]
fn skip_unavailable_roots_stop_at_first_low_and_drop_late_results() {
    let roots: BTreeSet<_> = ["a", "b", "c", "d"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let mut called = vec![];
    let pick = first_low(&roots, Instant::now(), |path| {
        called.push(path.to_owned());
        match path.to_str().unwrap() {
            "a" => None,
            "b" => Some(space(900 * GIB, 20 * GIB)),
            _ => Some(space(80 * GIB, 2 * GIB)),
        }
    })
    .unwrap();
    assert_eq!(called.len(), 3);
    assert_eq!(pick.at, Path::new("c"));
    assert!(first_low(&roots, Instant::now() - DEADLINE, |_| panic!("expired")).is_none());
}

#[test]
fn a_disabled_notice_cannot_be_delivered_by_a_pending_reader() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("state")))?;
    let ctx = egui::Context::default();
    let dir = root.path().to_owned();
    app.storage_notice.check = Some(Check {
        started: Instant::now(),
        roots: BTreeSet::from([dir.clone()]),
        job: Job::start(&ctx, move || {
            Ok(Some(Reading {
                at: dir,
                disk: space(100 * GIB, 0),
            }))
        }),
    });
    app.settings.disk_space_notices = false;
    let until = Instant::now() + Duration::from_secs(5);
    while app.storage_notice.check.is_some() {
        app.storage_notice(&ctx, false);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert!(!toast::showing(&ctx, NOTICE));
    assert_eq!(app.settings.disk_notice_at, 0);
    Ok(())
}

#[test]
fn storage_review_and_snooze_preserve_files_and_are_remembered_by_the_profile() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("worktrees");
    fs::create_dir_all(&root)?;
    fs::write(root.join("keep.txt"), "sample")?;
    let app = Desktop::new(Store::new(temp.path().join("state")))?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1100., 700.))
        .build_state(
            |ctx, app: &mut Desktop| {
                app.storage_notice(ctx, false);
                toast::show(ctx, &mut app.error, false);
            },
            app,
        );
    crate::configure_style(&h.ctx);
    let ctx = h.ctx.clone();
    for snooze in [false, true] {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        h.state_mut().show_disk_warning(
            &ctx,
            Reading {
                at: root.join("nested/".repeat(40)),
                disk: space(100 * GIB, 2 * GIB),
            },
            now,
        );
        h.run_steps(4);
        h.get_by_label("Your disk is almost full");
        if snooze {
            h.get_by_label("Dismiss notice").click();
        } else {
            h.get_by_label("Review storage").click();
            h.run_steps(4);
            h.get_by_label("Workspace storage");
            h.get_by_label_contains("2.0 GiB available out of 100.0 GiB");
            crate::controls::dialog_tests::fits_small(&mut h, "Done");
            h.get_by_label("Done").click();
        }
        h.run_steps(4);
        assert!(!h.state().storage_notice.reviewing);
        assert!(!toast::showing(&ctx, NOTICE));
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&h.state().settings)?)?;
        assert!(restored.disk_space_notices);
        let shown = restored.disk_notice_at;
        assert!(!eligible(shown, shown + DAY - 1));
        assert!(eligible(shown, shown + DAY));
        assert_eq!(fs::read_to_string(root.join("keep.txt"))?, "sample");
    }
    Ok(())
}
