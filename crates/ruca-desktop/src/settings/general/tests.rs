use super::*;
use crate::{Page, Store};
use egui_kittest::kittest::NodeT;
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

fn panel(root: &std::path::Path, width: f32) -> io::Result<Harness<'static, Desktop>> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(width, 650.))
        .build_state(
            |ctx, app: &mut Desktop| app.show(ctx),
            Desktop::new(Store::new(root.join("profile")))?,
        );
    crate::configure_style(&h.ctx);
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(4);
    Ok(h)
}

fn choose(h: &mut Harness<'_, Desktop>, query: &str, label: &str) {
    h.state_mut().settings_search = query.into();
    h.run_steps(3);
    h.get_all_by_label(label)
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap_or_else(|| panic!("search did not return {label}"))
        .click();
    h.run_steps(4);
    assert_eq!(h.state().settings_pane, Pane::General);
    assert!(
        matches!(&h.state().settings_target,Some((target,Some(_))) if target==label),
        "missing landing highlight for {label}: {:?}",
        h.state().settings_target
    );
}

#[test]
fn general_settings_updates_are_first_and_search_discloses_the_running_version() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path(), 1280.)?;
    assert!(
        h.get_by_label("Updates").rect().top()
            < h.get_by_role_and_label(egui::accesskit::Role::Label, "Workspaces")
                .rect()
                .top()
    );
    h.get_by_label(concat!("Ruca ", env!("CARGO_PKG_VERSION")));
    let button = h.get_by_label(CHECK);
    assert_eq!(
        button.accesskit_node().is_disabled(),
        !Updates::configured()
    );
    if !Updates::configured() {
        h.get_by_label("This build has no configured update source.");
    }
    assert_eq!(Pane::General.settings()[0], CHECK);
    choose(&mut h, "version", CHECK);
    assert!(h.state().settings_sub.is_none());
    Ok(())
}

#[test]
fn general_settings_search_lands_in_a_nested_page_and_returns_to_the_original_page()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path(), 1280.)?;
    choose(&mut h, "worktree location", "Workspace directory");
    assert_eq!(h.state().settings_sub, Some(WORKSPACE_FOLDER));
    h.get_by_label("Browse");
    choose(&mut h, "subfolder", "Folder per project");
    assert_eq!(h.state().settings_sub, Some(WORKSPACE_FOLDER));
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    assert_eq!(h.state().settings_sub, Some(WORKSPACE_FOLDER));
    assert!(h.state().settings_search.is_empty());
    h.get_all_by_label("General")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(h.state().settings_sub.is_none());
    h.get_by_label(WORKSPACE_FOLDER);
    h.get_by_label("Back to app").click();
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Workbench);
    Ok(())
}

#[test]
fn general_settings_a_narrow_window_keeps_the_folder_picker_and_app_controls_reachable()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path(), 760.)?;
    choose(&mut h, "address bar", "Default search engine");
    assert!(h.state().settings_sub.is_none());
    choose(&mut h, "workspace directory", "Workspace directory");
    let browse = h.get_by_label("Browse").rect();
    assert!(browse.right() <= 760. && browse.left() > 280.);
    let before = h.state().settings.folder_per_project;
    h.get_by_label("Folder per project").click();
    h.run_steps(2);
    assert_ne!(before, h.state().settings.folder_per_project);
    // Only a folder inside each project has no use for it.
    for (typed, off) in [("~/worktrees", false), (".ruca/worktrees", true)] {
        h.state_mut().settings.workspace_directory = typed.into();
        h.run_steps(2);
        let switch = h.get_by_label("Folder per project");
        assert_eq!(switch.accesskit_node().is_disabled(), off, "{typed}");
    }
    choose(&mut h, "terminal command", "Open in apps");
    assert!(h.state().settings_sub.is_none());
    let add = h.get_by_label("Add app").rect();
    assert!(add.right() <= 760. && add.left() > 280.);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn browser_memory_saver_is_opt_in_searchable_and_persisted_without_site_data() -> io::Result<()> {
    use crate::browser::idle::LABEL;
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path(), 1280.)?;
    assert_eq!(h.state().settings.browser_idle_hours, None);
    choose(&mut h, "memory saver", LABEL);
    h.state_mut().settings_search.clear();
    h.run_steps(3);
    h.get_by_label(LABEL).scroll_to_me();
    h.run_steps(4);
    h.get_by_label(LABEL).click();
    h.run_steps(3);
    assert_eq!(h.state().settings.browser_idle_hours, Some(4));
    h.get_by_label_contains("Temporary site data and sign-ins may be lost");
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    assert_eq!(
        crate::state::Saved::load(profile)
            .0
            .settings
            .browser_idle_hours,
        Some(4)
    );
    h.get_by_label(LABEL).click();
    h.run_steps(3);
    assert_eq!(h.state().settings.browser_idle_hours, None);
    assert!(!serde_json::to_string(&h.state().settings)?.contains("browser_idle_hours"));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn browser_default_zoom_is_searchable_offers_every_step_and_is_persisted() -> io::Result<()> {
    use crate::browser::zoom::LABEL;
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path(), 1280.)?;
    assert_eq!(h.state().settings.browser_default_zoom, 100);
    choose(&mut h, "page zoom", LABEL);
    h.state_mut().settings_search.clear();
    h.run_steps(3);
    h.get_by_label("Zoom for sites you haven't zoomed.")
        .scroll_to_me();
    h.run_steps(4);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, LABEL)
        .click();
    h.run_steps(3);
    // The last step is there, below what the open list shows.
    h.get_by_label("500%");
    h.get_by_label("50%").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.browser_default_zoom, 50);
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    let saved = crate::state::Saved::load(profile).0.settings;
    assert_eq!(saved.browser_default_zoom, 50);
    Ok(())
}
