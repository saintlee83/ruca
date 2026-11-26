//! Notices when something under the open workspace changes on disk.

use eframe::egui;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Watch {
    changed: Arc<AtomicBool>,
    // Watching stops when this is dropped.
    _watcher: RecommendedWatcher,
}

impl Watch {
    /// Watches `root` and everything under it. The window is woken shortly after a change,
    /// not at once: a build writes thousands of files in a row.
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
        let noticed = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            watch.take()
        });
        assert!(noticed);
        Ok(())
    }
}
