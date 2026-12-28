//! A preview is owned by the workspace and tab that opened it. Only a
//! regular, saved workspace page can start a local browsing session.
use super::{Browser, Url, content_type, egui, local_file, local_url, servable};
use crate::Desktop;
#[cfg(target_os = "macos")]
use crate::{Tab, tabs::Tabs};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Root {
    pub path: PathBuf,
    dir: Arc<Dir>,
}

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let dir = crate::explorer::open_root(&path)?;
        Ok(Self {
            path,
            dir: Arc::new(dir),
        })
    }

    /// The web view can outlive the selected workspace. Follow only the
    /// canonical path inside its original directory handle. Opening each
    /// component without following links also protects a late replacement.
    fn file(&self, url: &Url) -> Option<(&'static str, cap_std::fs::File)> {
        // The app's own window can wait for this.
        ruca_workspace::reach::answers(&self.path).ok()?;
        let file = local_file(&self.path, url)?;
        let relative = file.strip_prefix(&self.path).ok()?;
        if !servable(relative) {
            return None;
        }
        let mut parent = self.dir.try_clone().ok()?;
        for part in relative.parent()?.components() {
            let Component::Normal(name) = part else {
                return None;
            };
            parent = parent.open_dir_nofollow(name).ok()?;
        }
        let name = relative.file_name()?;
        if !parent.symlink_metadata(name).ok()?.is_file() {
            return None;
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let opened = parent.open_with(name, &options).ok()?;
        opened
            .metadata()
            .ok()?
            .is_file()
            .then_some((content_type(relative)?, opened))
    }

    pub fn read(&self, url: &Url) -> Option<(&'static str, Vec<u8>)> {
        let (kind, mut file) = self.file(url)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        Some((kind, bytes))
    }

    #[cfg(target_os = "macos")]
    fn same_directory(&self, root: &Dir) -> io::Result<bool> {
        let handle = |dir: &Dir| same_file::Handle::from_file(dir.try_clone()?.into_std_file());
        Ok(handle(&self.dir)? == handle(root)?)
    }
}

pub(crate) fn html(path: &Path) -> bool {
    servable(path)
        && matches!(path.extension().and_then(|v|v.to_str()),Some(ext) if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

impl Browser {
    pub fn open_file(&mut self, root: &Path, file: &Path, ctx: &egui::Context) -> io::Result<()> {
        ruca_workspace::reach::answers(root)?;
        let local = Root::open(root)?;
        let url = local_url(root, file)?;
        if local.file(&url).is_none() {
            return Err(io::Error::other(
                "Choose an existing page in this workspace.",
            ));
        }
        self.local_root = Some(local);
        self.go(url, ctx)
    }
}

#[cfg(target_os = "macos")]
impl Tabs {
    /// Reopening the same preview refreshes it in place. Never reuse a web
    /// tab, a preview from another split, or a tab navigated to another file.
    fn reveal_page(&mut self, mut browser: Browser, source: usize, beside: bool) {
        let second = self.in_group(source) ^ (beside && self.group.is_some());
        let id = self
            .group_indices(second)
            .into_iter()
            .find_map(|at| {
                let Tab::BrowserPage(id) = self.list[at] else {
                    return None;
                };
                let page = self.browser_pages.open.get(&id)?;
                (page.local_root.is_some() && page.address() == browser.address()).then_some(id)
            })
            .unwrap_or_else(super::Uuid::new_v4);
        if let Some(before) = self.browser_pages.open.remove(&id) {
            // The notes are the user's, not the page's.
            browser.annotate = before.annotate;
            browser.annotate.left_page();
            browser.viewport = before.viewport;
        }
        self.browser_pages.open.insert(id, browser);
        self.reveal_in_group(Tab::BrowserPage(id), second);
        if beside && self.group.is_none() {
            self.side = Some(source);
        }
    }
}

impl Desktop {
    pub(crate) fn open_page(&mut self, file: &Path, ctx: &egui::Context) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let index = self.benches.get(&workspace).map_or(0, |tabs| tabs.front);
        self.preview_page(ctx, &workspace, file, index, false);
    }

    pub(crate) fn preview_page(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        file: &Path,
        source: usize,
        beside: bool,
    ) {
        if self.workspace.as_deref() != Some(workspace) || self.next.is_some() {
            return;
        }
        let result = self.show_page(ctx, workspace, file, source, beside);
        if let Err(e) = result {
            self.error = Some(e.to_string());
        }
    }

    #[cfg(target_os = "macos")]
    fn show_page(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        file: &Path,
        source: usize,
        beside: bool,
    ) -> io::Result<()> {
        let mut browser = Browser::default();
        browser.open_file(workspace, file, ctx)?;
        let invalid =
            || io::Error::other("The workspace changed. Reopen it before previewing this file.");
        let root = browser.local_root.as_ref().ok_or_else(invalid)?;
        let explorer = self.explorer.as_ref().ok_or_else(invalid)?;
        if !root.same_directory(&explorer.root)? {
            return Err(invalid());
        }
        let dirty = explorer
            .documents
            .iter()
            .any(|doc| doc.dirty() && workspace.join(&doc.path) == file);
        let tabs = self.benches.entry(workspace.to_owned()).or_default();
        tabs.reveal_page(browser, source, beside);
        if dirty {
            crate::toast::info(
                ctx,
                "Showing the last saved version. Save the file and reload to see your edits.",
            );
        }
        ctx.request_repaint();
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn show_page(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        file: &Path,
        _source: usize,
        _beside: bool,
    ) -> io::Result<()> {
        self.browser.open_file(workspace, file, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hidden_paths_directories_and_non_page_links_cannot_be_requested_as_previews()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("work");
        fs::create_dir_all(workspace.join("not-a-file.html"))?;
        fs::create_dir_all(workspace.join(".cache"))?;
        fs::write(workspace.join(".cache/hidden.htm"), "not a preview")?;
        fs::write(workspace.join("Page.HTM"), "normal")?;
        assert!(html(Path::new("Page.HTM")));
        assert!(!html(Path::new(".cache/hidden.htm")));
        assert!(!html(Path::new("/work/not-relative.html")));
        assert!(!html(Path::new("../outside.html")));
        assert!(local_url(&workspace, &workspace.join("not-a-file.html")).is_err());
        let root = Root::open(&workspace)?;
        for raw in [
            "ruca-file://workspace:1234/Page.HTM",
            "ruca-file://user@workspace/Page.HTM",
            "ruca-file://workspace/.cache/hidden.htm",
            "ruca-file://workspace/not-a-file.html",
        ] {
            assert!(root.read(&Url::parse(raw).unwrap()).is_none());
        }
        // An open preview keeps nobody from deleting the workspace.
        fs::remove_dir_all(&workspace)?;
        assert!(!workspace.exists());
        drop(root);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_preview_never_follows_a_workspace_replaced_after_grant() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("work");
        fs::create_dir(&workspace)?;
        let file = workspace.join("index.html");
        fs::write(&file, "approved")?;
        let root = Root::open(&workspace)?;
        let url = local_url(&workspace, &file)?;
        fs::rename(&workspace, temp.path().join("old"))?;
        fs::create_dir(&workspace)?;
        fs::write(&file, "replacement")?;
        assert_eq!(root.read(&url).unwrap().1, b"approved");
        fs::remove_file(temp.path().join("old/index.html"))?;
        std::os::unix::fs::symlink(&file, temp.path().join("old/index.html"))?;
        assert!(root.read(&url).is_none());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_html_preview_belongs_to_its_split_keeps_dirty_source_and_drops_the_grant_on_close()
    -> io::Result<()> {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let workspace = h.state().workspace.clone().unwrap();
        let file = Path::new("hello 한글.html");
        fs::write(workspace.join(file), "<h1>saved</h1>")?;
        let app = h.state_mut();
        app.settings.autosave = false;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.browser.restore("https://preserve.example/path");
        app.explorer.as_mut().unwrap().preview(file.to_owned())?;
        app.explorer
            .as_mut()
            .unwrap()
            .documents
            .last_mut()
            .unwrap()
            .text
            .push_str("pending");
        let tabs = app.benches.get_mut(&workspace).unwrap();
        tabs.reveal(Tab::File(file.to_owned()));
        tabs.move_to_group(tabs.front, true, false, false);
        h.run_steps(3);
        let prev = h.state().benches[&workspace].group_fronts().unwrap().0;
        h.get_by_label("Preview HTML").click();
        h.run_steps(3);
        let app = h.state();
        let tabs = &app.benches[&workspace];
        let Tab::BrowserPage(id) = tabs.front().unwrap() else {
            panic!("no preview")
        };
        let id = *id;
        let tab_count = tabs.list.len();
        assert!(tabs.in_group(tabs.front));
        assert_eq!(tabs.group_fronts(), Some((prev, tabs.front)));
        assert_eq!(
            app.browser.saved_address(),
            Some("https://preserve.example/path")
        );
        assert!(
            !tabs.browser_pages.open[&id]
                .address()
                .unwrap()
                .contains("pending")
        );
        assert!(
            tabs.browser_pages.open[&id]
                .address()
                .unwrap()
                .starts_with("ruca-file://workspace/hello%20")
        );
        assert!(tabs.browser_pages.saved_address(id).is_none());
        let snapshot = serde_json::to_string(&app.snapshot(&h.ctx))?;
        assert!(!snapshot.contains("ruca-file://"));
        assert!(
            app.explorer
                .as_ref()
                .unwrap()
                .documents
                .iter()
                .any(|doc| doc.path == file && doc.dirty())
        );
        assert_eq!(fs::read_to_string(workspace.join(file))?, "<h1>saved</h1>");
        h.get_all_by_role_and_label(Role::Button, "hello 한글.html")
            .next()
            .unwrap()
            .click_secondary();
        h.run_steps(3);
        h.get_by_label("Open in Ruca Browser").click();
        h.run_steps(3);
        let tabs = &h.state().benches[&workspace];
        assert_eq!(tabs.list.len(), tab_count);
        assert!(matches!(tabs.front(),Some(Tab::BrowserPage(open)) if *open==id));
        let front = tabs.front;
        h.state_mut().close_or_ask(&workspace, front);
        h.run_steps(3);
        let pages = &h.state().benches[&workspace].browser_pages;
        assert!(!pages.open.contains_key(&id) && !pages.closed.contains_key(&id));
        h.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::T,
        );
        h.run_steps(3);
        let tabs = &h.state().benches[&workspace];
        let Some(Tab::BrowserPage(reopened)) = tabs.front() else {
            panic!("expected a blank reopened tab")
        };
        assert!(tabs.browser_pages.open[reopened].local_root.is_none());
        assert!(tabs.browser_pages.open[reopened].address().is_none());
        Ok(())
    }
}
