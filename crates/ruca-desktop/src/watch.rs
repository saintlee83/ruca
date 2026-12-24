//! Notices when something under the open workspace changes on disk.

use eframe::egui;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Where Git keeps what belongs to a linked worktree outside of it: the directory with its
/// index and HEAD, and the branches of the repository it is linked to. A stage or a commit
/// made in a terminal changes nothing under the worktree itself.
fn git_metadata(root: &Path) -> Vec<PathBuf> {
    // In the main worktree `.git` is a directory under the root, and this read fails.
    let Ok(pointer) = std::fs::read_to_string(root.join(".git")) else {
        return vec![];
    };
    let Some(own) = pointer.trim().strip_prefix("gitdir: ") else {
        return vec![];
    };
    let own = root.join(own);
    let shared = std::fs::read_to_string(own.join("commondir"))
        .map(|common| own.join(common.trim()).join("refs"));
    // The watcher wants the path the system knows a folder by.
    let known = |path: PathBuf| path.canonicalize().ok();
    known(own.clone())
        .into_iter()
        .chain(shared.ok().and_then(known))
        .collect()
}

pub struct Watch {
    changed: Arc<AtomicBool>,
    // Watching stops when this is dropped.
    _watcher: RecommendedWatcher,
}

impl Watch {
    /// Watches `root`, everything under it and what Git keeps for it elsewhere. The window
    /// is woken shortly after a change, not at once: a build writes thousands of files in a
    /// row.
    pub fn start(ctx: &egui::Context, root: &Path) -> notify::Result<Self> {
        let changed = Arc::new(AtomicBool::new(false));
        let (flag, ctx) = (changed.clone(), ctx.clone());
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if event.is_ok_and(|event| !event.kind.is_access()) {
                    flag.store(true, Ordering::Relaxed);
                    ctx.request_repaint_after(Duration::from_millis(300));
                }
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        for directory in git_metadata(root) {
            // Without it the panel is refreshed by hand, as before.
            let _ = watcher.watch(&directory, RecursiveMode::Recursive);
        }
        Ok(Self {
            changed,
            _watcher: watcher,
        })
    }

    /// Whether a change is waiting to be taken.
    pub fn pending(&self) -> bool {
        self.changed.load(Ordering::Relaxed)
    }

    /// Whether anything changed since this was last taken.
    pub fn take(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_under_the_root_is_noticed() -> notify::Result<()> {
        let root = tempfile::tempdir()?;
        // The watcher reports the path the system knows the folder by.
        let path = root.path().canonicalize()?;
        std::fs::create_dir(path.join("deep"))?;
        let watch = Watch::start(&egui::Context::default(), &path)?;
        // Events from before the watch started may still arrive; let them pass.
        std::thread::sleep(Duration::from_millis(500));
        watch.take();
        std::fs::write(path.join("deep/file"), "changed")?;
        let noticed = (0..1200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            watch.take()
        });
        assert!(noticed);
        Ok(())
    }

    #[test]
    fn a_linked_worktree_is_watched_where_git_keeps_its_index_and_refs() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?;
        let git = |directory: &str, args: &[&str]| {
            let done = std::process::Command::new("git")
                .current_dir(path.join(directory))
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output();
            assert!(done.is_ok_and(|out| out.status.success()), "git {args:?}");
        };
        git("", &["init", "-q", "-b", "main", "main"]);
        git("main", &["commit", "-q", "--allow-empty", "-m", "init"]);
        git("main", &["worktree", "add", "-q", "../linked"]);
        std::fs::write(path.join("linked/file"), "new")?;
        let watch = Watch::start(&egui::Context::default(), &path.join("linked"))
            .map_err(std::io::Error::other)?;
        let noticed = || {
            (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                watch.take()
            })
        };
        std::thread::sleep(Duration::from_millis(500));
        watch.take();
        // Neither changes a file under the worktree itself.
        git("linked", &["add", "file"]);
        assert!(noticed(), "a stage");
        std::thread::sleep(Duration::from_millis(500));
        watch.take();
        git("main", &["branch", "other"]);
        assert!(noticed(), "a branch");
        Ok(())
    }
}
