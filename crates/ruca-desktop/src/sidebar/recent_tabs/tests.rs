use super::*;
use crate::{configure_style, egui, sidebar::Listing};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::Store;
use std::{fs, io, time::Instant};

type Window = Harness<'static, Desktop>;

fn window(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let store = Store::new(root.join("profile"));
    let mut projects = vec![];
    for name in ["alpha", "beta"] {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        for at in 1..=5 {
            fs::write(dir.join(format!("{name}-{at}.rs")), "saved")?;
        }
        projects.push(store.add(&dir)?);
    }
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.tab_order_recent = false;
    app.settings.preview_tabs = false;
    for project in projects.iter().rev() {
        let mut tabs = Tabs::new(
            (1..=5)
                .map(|at| Tab::File(format!("{}-{at}.rs", project.name).into()))
                .collect(),
            0,
        );
        tabs.move_to_group(2, true, false, false);
        tabs.focus(0);
        app.benches.insert(project.path.clone(), tabs);
        app.select_project(Some(project.clone()), Some(project.path.clone()));
        app.listings.insert(
            project.path.clone(),
            Listing {
                workspaces: app.workspaces.clone(),
                metadata: app.metadata.clone(),
                pulls_at: Some(Instant::now()),
                ..Default::default()
            },
        );
    }
    let mut h = Harness::builder()
        .with_size(egui::vec2(1580., 890.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    Ok((h, projects[0].path.clone(), projects[1].path.clone()))
}

fn jump(h: &mut Window, query: &str) {
    h.state_mut().palette = Some(query.to_owned());
    h.run_steps(3);
    h.get_by_label("Open Tabs");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
}

#[test]
fn a_blank_palette_expands_six_recent_tabs_without_expanding_workspaces_and_resets_on_close()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, _) = window(root.path())?;
    let mut seen = vec![];
    for index in [0, 4, 1, 4] {
        h.state_mut().benches.get_mut(&alpha).unwrap().focus(index);
        h.run_steps(2);
        seen.push(h.state().benches[&alpha].list[index].key());
    }
    assert_eq!(h.state().recent_tabs.order.len(), 3);
    assert_eq!(h.state().recent_tabs.order[0].1, seen[3]);
    assert_eq!(h.state().recent_tabs.order[1].1, seen[2]);
    for _ in 0..2 {
        h.state_mut().palette = Some(String::new());
        h.run_steps(4);
        h.get_by_label("Recent Chats & Terminals");
        // The mark is on the last row, and goes to the first of the new ones.
        h.key_press(egui::Key::ArrowUp);
        h.run_steps(2);
        let mark = |h: &Window| {
            let mark = egui::Id::new("jump-palette");
            h.ctx.data(|d| d.get_temp::<usize>(mark)).unwrap()
        };
        assert!(mark(&h) > 6);
        h.get_by_label("See more tabs").click();
        h.run_steps(4);
        assert_eq!(mark(&h), 6);
        assert!(h.state().palette.is_some());
        assert!(h.query_by_label("See more tabs").is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.state().palette.is_none());
    }
    Ok(())
}

#[test]
fn a_jump_reveals_the_existing_split_tab_without_changing_the_strip_or_losing_a_draft()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, beta) = window(root.path())?;
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "editing".into();
    jump(&mut h, "alpha-3.rs");
    assert!(h.state().next.is_none());
    let tabs = &h.state().benches[&alpha];
    assert_eq!(tabs.title(tabs.front), "alpha-3.rs");
    assert!(tabs.in_group(tabs.front));
    jump(&mut h, "beta-3.rs");
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    let tabs = &h.state().benches[&alpha];
    assert_eq!(tabs.title(tabs.front), "alpha-3.rs");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[0].text,
        "editing"
    );
    jump(&mut h, "beta-3.rs");
    h.get_by_label("Unsaved Changes");
    h.state_mut()
        .benches
        .get_mut(&beta)
        .unwrap()
        .list
        .swap(1, 2);
    h.get_by_label("Don't Save").click();
    h.run_steps(5);
    assert_eq!(h.state().workspace.as_ref(), Some(&beta));
    let tabs = &h.state().benches[&beta];
    assert_eq!(tabs.list.len(), 5);
    assert_eq!(tabs.front, 1);
    assert_eq!(tabs.title(tabs.front), "beta-3.rs");
    assert!(tabs.in_group(tabs.front));
    assert_eq!(fs::read_to_string(alpha.join("alpha-1.rs"))?, "saved");
    Ok(())
}

#[test]
fn closing_a_target_while_save_is_open_never_selects_its_replacement() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, beta) = window(root.path())?;
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "changed".into();
    jump(&mut h, "beta-2.rs");
    h.get_by_label("Unsaved Changes");
    h.state_mut().benches.get_mut(&beta).unwrap().close(1);
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert_eq!(h.state().workspace.as_ref(), Some(&alpha));
    assert!(h.state().next.is_none());
    Ok(())
}

#[test]
fn visits_ignore_pending_shells_and_use_workspace_scoped_ids() {
    let mut recent = RecentTabs::default();
    recent.visit(Path::new("first"), &Tab::Chat);
    recent.visit(Path::new("second"), &Tab::Chat);
    recent.visit(
        Path::new("first"),
        &Tab::Starting(ruca_sessions::Uuid::new_v4()),
    );
    assert_eq!(recent.order.len(), 2);
    assert_eq!(recent.order[0].0, Path::new("second"));
    for _ in 0..200 {
        recent.visit(Path::new("more"), &Tab::new_chat());
    }
    assert_eq!(recent.order.len(), 128);
}
