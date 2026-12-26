//! Orca's Open commit in browser, from the menus of the history and of the graph.
use crate::{job::Job, toast};
use eframe::egui::{Context, Id, OpenUrl, Ui};
use ruca_workspace::index::hosted::published_commit_url;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

type Asked = Arc<Mutex<Job<String>>>;

fn asked() -> Id {
    Id::new("open-commit-in-browser")
}

pub(super) fn menu_item(ui: &mut Ui, path: &Path, commit: &str) {
    if ui.button("Open commit in browser").clicked() {
        let (path, commit) = (path.to_owned(), commit.to_owned());
        let job = Job::start(ui.ctx(), move || published_commit_url(&path, &commit));
        ui.data_mut(|d| d.insert_temp::<Asked>(asked(), Arc::new(Mutex::new(job))));
        ui.close();
    }
}

/// Opens the page asked for last, once Git told which remote has the commit.
pub(crate) fn open_asked(ctx: &Context) {
    let Some(job) = ctx.data(|d| d.get_temp::<Asked>(asked())) else {
        return;
    };
    let Some(found) = job.lock().unwrap().poll() else {
        return;
    };
    ctx.data_mut(|d| d.remove::<Asked>(asked()));
    match found {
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
