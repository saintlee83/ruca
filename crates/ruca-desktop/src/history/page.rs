//! Orca's Open commit in browser, from the menus of the history and of the graph, and its Copy
//! Remote URL of the editor's gutter.
use crate::{job::Job, toast};
use eframe::egui::{Context, Id, OpenUrl, Ui};
use ruca_workspace::index::hosted::published_commit_url;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};

/// The search for an address, which is copied or else opened.
type Asked = (Arc<Mutex<Job<String>>>, bool);

fn asked() -> Id {
    Id::new("open-commit-in-browser")
}

pub(crate) fn ask(
    ctx: &Context,
    copy: bool,
    find: impl FnOnce() -> io::Result<String> + Send + 'static,
) {
    let job = Arc::new(Mutex::new(Job::start(ctx, find)));
    ctx.data_mut(|d| d.insert_temp::<Asked>(asked(), (job, copy)));
}

pub(super) fn menu_item(ui: &mut Ui, path: &Path, commit: &str) {
    if ui.button("Open commit in browser").clicked() {
        let (path, commit) = (path.to_owned(), commit.to_owned());
        ask(ui.ctx(), false, move || {
            published_commit_url(&path, &commit)
        });
        ui.close();
    }
}

/// Opens or copies the page asked for last, once Git told which remote has the commit.
pub(crate) fn open_asked(ctx: &Context) {
    let Some((job, copy)) = ctx.data(|d| d.get_temp::<Asked>(asked())) else {
        return;
    };
    let Some(found) = job.lock().unwrap().poll() else {
        return;
    };
    ctx.data_mut(|d| d.remove::<Asked>(asked()));
    match found {
        Ok(url) if copy => toast::copy(ctx, url, "remote URL"),
        Ok(url) => ctx.open_url(OpenUrl::new_tab(url)),
        Err(error) => toast::info(ctx, error.to_string()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use eframe::egui::OutputCommand;
    use egui_kittest::Harness;
    use std::time::{Duration, Instant};

    /// Draws until the system's browser is asked for `page`.
    pub(in crate::history) fn opens<S>(h: &mut Harness<'_, S>, page: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            h.run_steps(1);
            let commands = &h.output().platform_output.commands;
            if commands
                .iter()
                .any(|c| matches!(c, OutputCommand::OpenUrl(open) if open.url == page))
            {
                return;
            }
            assert!(Instant::now() < until, "{page} was not opened");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
