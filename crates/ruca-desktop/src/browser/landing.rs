//! New Tab uses the current workspace's existing sidebar snapshot. It does
//! not start requests to task providers or retain an index across switches.
use super::{Path, Uuid, address, egui};
#[cfg(target_os = "macos")]
use crate::Tab;
use crate::{Desktop, sidebar};
use ruca_workspace::{github::sidebar::Reviews, references::Reference};
use url::Url;

#[derive(Default)]
pub(super) struct Landing {
    rows: Vec<(String, Url)>,
    clicked: Option<Url>,
    pub(super) hovered: Option<Url>,
}

impl Landing {
    fn for_workspace(links: &[Reference], reviews: &Reviews, branch: Option<&str>) -> Self {
        let mut page = Self::default();
        let mut matched = None;
        let open = reviews.each().find_map(|reviews| {
            let pull = sidebar::pull_for(&reviews.open, branch)?;
            Some((reviews.repo.as_ref()?, pull))
        });
        if let Some((repo, pull)) = open
            && let Ok(link) =
                Reference::parse(&format!("https://github.com/{repo}/pull/{}", pull.number))
            && let Ok(url) = address(&link.url)
        {
            let name = pull
                .title
                .split_whitespace()
                .take(48)
                .collect::<Vec<_>>()
                .join(" ");
            let state = if pull.is_draft { "Draft PR" } else { "PR" };
            page.rows
                .push((format!("{state} #{} · {name}", pull.number), url));
            matched = Some(link.key);
        }
        for item in links.iter().filter(|l| l.selected) {
            if Some(&item.key) != matched.as_ref()
                && let Ok(url) = address(&item.url)
            {
                page.rows.push((sidebar::display::link_label(item), url));
            }
        }
        page
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        if self.rows.is_empty() {
            return;
        }
        ui.add_space(16.);
        ui.label(egui::RichText::new("Linked work").size(12.).weak());
        for (name, url) in &self.rows {
            let link = ui.add(
                egui::Label::new(egui::RichText::new(name).color(ui.visuals().hyperlink_color))
                    .truncate()
                    .sense(egui::Sense::click()),
            );
            ui.ctx().accesskit_node_builder(link.id, |node| {
                node.set_role(egui::accesskit::Role::Link);
                node.set_label(name.as_str());
            });
            if link.hovered() {
                self.hovered = Some(url.clone());
            }
            if link
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.clicked = Some(url.clone());
            }
        }
    }
}

impl Desktop {
    fn browser_landing(&self, workspace: &Path, id: Option<Uuid>) -> Landing {
        if self.workspace.as_deref() != Some(workspace) {
            return Landing::default();
        }
        let browser = match id {
            Some(id) => self
                .benches
                .get(workspace)
                .and_then(|tabs| tabs.browser_pages.open.get(&id)),
            None => Some(&self.browser),
        };
        if browser.is_some_and(|browser| {
            browser.committed.is_some()
                || browser.local_root.is_some()
                || browser.artifact.is_some()
        }) {
            return Landing::default();
        }
        let Some(project) = &self.project else {
            return Landing::default();
        };
        let Some(worktree) = self.workspaces.iter().find(|w| w.path == workspace) else {
            return Landing::default();
        };
        let Some(listing) = self.listings.get(&project.path) else {
            return Landing::default();
        };
        let links = self
            .workspace_details(project, workspace)
            .map_or(&[][..], |details| details.links.as_slice());
        Landing::for_workspace(links, &listing.pulls, worktree.branch.as_deref())
    }

    pub(crate) fn browser_panel(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Path,
        id: Option<Uuid>,
        focused: bool,
        terminals: &[(Uuid, String)],
    ) {
        let mut landing = self.browser_landing(workspace, id);
        let browser = match id {
            Some(id) => self
                .benches
                .get_mut(workspace)
                .expect("the tab's workspace")
                .browser_pages
                .open(id),
            None => &mut self.browser,
        };
        if let Some(reader) = &mut browser.artifact {
            if ui
                .push_id(("artifact-tab", workspace, id), |ui| {
                    reader.tab(ui, workspace)
                })
                .inner
            {
                self.page = crate::Page::Artifacts;
                ui.ctx().request_repaint();
            }
            return;
        }
        browser.engine = self.settings.search_engine.clone();
        #[cfg(target_os = "macos")]
        {
            browser.annotate.targets = terminals.to_vec();
        }
        // Pages open in windows of their own here, where nothing is annotated.
        #[cfg(not(target_os = "macos"))]
        let _ = terminals;
        // The address bar offers the servers too, so they are read before the first letter, but
        // not while the user is in another window.
        let watch = ui.input(|i| i.focused)
            && browser
                .address_input
                .is_some_and(|id| ui.memory(|m| m.has_focus(id)));
        #[cfg(target_os = "macos")]
        let watch = watch || browser.watch_servers();
        if watch {
            let scan = self.ports.watch_browser(ui.ctx(), &self.store, workspace);
            browser.servers = self.ports.live(workspace).iter().map(|l| l.port).collect();
            browser.servers.sort_unstable();
            browser.servers.dedup();
            #[cfg(target_os = "macos")]
            browser.servers_updated(ui.ctx(), scan);
            #[cfg(not(target_os = "macos"))]
            let _ = scan;
        }
        let pane = ui.max_rect();
        ui.push_id(("browser", workspace, id), |ui| {
            browser.show(ui, workspace, focused, &mut landing)
        });
        let settings = std::mem::take(&mut browser.wants_settings);
        #[cfg(target_os = "macos")]
        let ask = browser.annotate.take_ask();
        if let Some(url) = landing.clicked {
            // Legacy link tabs are shared between workspaces. A workspace
            // task opened there gets an independent browser in this strip.
            #[cfg(target_os = "macos")]
            if id.is_none() {
                let tabs = self
                    .benches
                    .get_mut(workspace)
                    .expect("the tab's workspace");
                if let Some(at) = tabs.index_of(&Tab::Browser.key()) {
                    let page = tabs
                        .browser_pages
                        .restore(Uuid::new_v4(), Some(url.as_str()));
                    tabs.insert_in_group(Tab::BrowserPage(page), tabs.in_group(at), None);
                    ui.ctx().request_repaint();
                }
                return;
            }
            if let Err(err) = browser.go(url, ui.ctx()) {
                self.error = Some(err.to_string());
            }
        }
        if settings {
            let general = crate::settings::Pane::General;
            self.open_setting(ui.ctx(), general, super::home::LABEL);
        }
        #[cfg(target_os = "macos")]
        if let Some(target) = ask {
            self.send_page_notes(ui.ctx(), workspace, id, target);
        }
        self.address_suggestions(ui, pane, workspace, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_workspace::github::PullRequest;
    use std::io;

    #[test]
    fn only_selected_references_and_one_matching_branch_review_are_listed() -> io::Result<()> {
        let mut issue = Reference::parse("https://github.com/acme/app/issues/41")?;
        issue.selected = true;
        let mut selected = Reference::parse("https://github.com/ACME/app/pull/42")?;
        selected.selected = true;
        let observed = Reference::parse("https://github.com/acme/app/issues/43")?;
        let refs = [issue, selected, observed];
        let mut reviews = Reviews {
            repo: Some("acme/app".into()),
            ..Default::default()
        };
        reviews.open.push(PullRequest {
            number: 42,
            title: "Render\n한글".into(),
            head_ref_name: "preview".into(),
            base_ref_name: "main".into(),
            is_draft: false,
        });
        let page = Landing::for_workspace(&refs, &reviews, Some("preview"));
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.rows[0].0, "PR #42 · Render 한글");
        assert_eq!(
            page.rows[0].1.as_str(),
            "https://github.com/acme/app/pull/42"
        );
        assert_eq!(page.rows[1].0, "GitHub #41");
        assert!(
            Landing::for_workspace(&[], &reviews, Some("main"))
                .rows
                .is_empty()
        );
        assert!(Landing::for_workspace(&[], &reviews, None).rows.is_empty());
        // In a fork, the pull request of its original project goes first.
        let fork = Reviews {
            repo: Some("me/app".into()),
            upstream: Some(Box::new(reviews)),
            ..Default::default()
        };
        let page = Landing::for_workspace(&[], &fork, Some("preview"));
        assert_eq!(
            page.rows[0].1.as_str(),
            "https://github.com/acme/app/pull/42"
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn switching_worktrees_replaces_new_tab_links_and_keeps_their_page_in_the_correct_strip()
    -> io::Result<()> {
        use crate::Store;
        use egui_kittest::{Harness, kittest::Queryable};
        use ruca_workspace::references::Edit;
        use std::{
            fs,
            process::Command,
            time::{Duration, Instant},
        };
        let temp = tempfile::tempdir()?;
        let repo = temp.path().join("repo");
        fs::create_dir(&repo)?;
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "--allow-empty", "-qm", "initial"],
        ] {
            let output = Command::new("git")
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=local@example.invalid",
                ])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let store = Store::new(temp.path().join("state"));
        let project = store.add(&repo)?;
        let main = store.workspaces(&project, false)?.remove(0);
        let other = store.create_worktree(&project, "other", Some(&temp.path().join("other")))?;
        for (workspace, number) in [(&main, 41), (&other, 43)] {
            store.update_reference(
                &project,
                workspace,
                &format!("https://github.com/acme/app/issues/{number}"),
                Edit::Select,
            )?;
        }
        let mut app = Desktop::new(store)?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.select_workspace(main.path.clone());
        app.benches
            .get_mut(&main.path)
            .unwrap()
            .reveal(Tab::Browser);
        let mut h = Harness::builder()
            .with_size(egui::vec2(1060., 720.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        let end = Instant::now() + Duration::from_secs(8);
        while h.query_by_label("GitHub #41").is_none() {
            assert!(Instant::now() < end, "workspace links never loaded");
            h.run_steps(2);
            std::thread::sleep(Duration::from_millis(12));
        }
        assert!(h.query_by_label("GitHub #43").is_none());
        h.get_by_label("GitHub #41").hover();
        h.run_steps(3);
        assert_eq!(
            h.get_by_label("Link destination").value().as_deref(),
            Some("https://github.com/acme/app/issues/41")
        );
        assert!(h.state().browser.address().is_none());
        h.get_by_label("GitHub #41").click();
        h.run_steps(4);
        let Some(Tab::BrowserPage(id)) = h.state().front_tab() else {
            panic!("expected a workspace-owned page")
        };
        let id = *id;
        assert!(h.query_by_label("Link destination").is_none());
        assert_eq!(
            h.state().benches[&main.path]
                .browser_pages
                .saved_address(id),
            Some("https://github.com/acme/app/issues/41")
        );
        assert!(h.state().browser.address().is_none());
        h.state_mut().select_workspace(other.path.clone());
        h.state_mut()
            .benches
            .get_mut(&other.path)
            .unwrap()
            .reveal(Tab::Browser);
        h.run_steps(4);
        h.get_by_label("GitHub #43");
        assert!(h.query_by_label("GitHub #41").is_none());
        assert!(
            h.state().benches[&other.path]
                .browser_pages
                .saved_address(id)
                .is_none()
        );
        assert!(h.state().browser_landing(&main.path, None).rows.is_empty());
        h.state_mut().select_workspace(main.path.clone());
        h.run_steps(3);
        assert!(matches!(h.state().front_tab(),Some(Tab::BrowserPage(page)) if *page==id));
        Ok(())
    }
}
