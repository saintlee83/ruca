//! What the dialog to add a project has to know of a folder, looked up beside the window's thread:
//! a folder that is typed or picked can be on a disk that does not answer.
use super::is_repository;
use crate::{AddStep, Desktop, Form, job::Job, reach::glance};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long an answer about a name counts. The folder can be made or go outside of Ruca.
const FRESH: Duration = Duration::from_secs(2);

/// A folder chosen in the first step, until it is known what it is.
pub(crate) struct FolderLook {
    /// What stood in the field. With another text there nobody waits for the answer any more.
    typed: String,
    folder: PathBuf,
    /// Whether it is a folder without Git, which is asked about first.
    job: Job<bool>,
}

impl Desktop {
    /// Looks at the folder chosen in the first step, and gives it if it can be added at once.
    pub(crate) fn look_at(&mut self, ctx: &egui::Context, folder: PathBuf) -> Option<PathBuf> {
        let Some(Form::Project { path, .. }) = &self.form else {
            return None;
        };
        self.error = None;
        let at = folder.clone();
        self.folder_look = Some(FolderLook {
            typed: path.clone(),
            job: Job::on(ctx, &folder, move || Ok(!is_repository(&at) && at.is_dir())),
            folder,
        });
        self.looked_at(glance())
    }

    /// The folder that was looked at if it can be added: a repository, or none at all, which adding
    /// it says. For one without Git the dialog asks.
    pub(crate) fn looked_at(&mut self, limit: Duration) -> Option<PathBuf> {
        let look = self.folder_look.as_ref()?;
        let waits = self.project_picker.is_none()
            && matches!(
                &self.form,
                Some(Form::Project { step: AddStep::Start, path, .. }) if *path == look.typed
            );
        if !waits {
            self.folder_look = None;
            return None;
        }
        let answer = look.job.settle(limit)?;
        let look = self.folder_look.take()?;
        match answer {
            Ok(false) => return Some(look.folder),
            Ok(true) => {
                if let Some(Form::Project { step, .. }) = &mut self.form {
                    *step = AddStep::Folder;
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        None
    }
}

/// Whether the folder of a new project is there already, as the disk said it last.
#[derive(Default)]
pub(crate) struct NameLook {
    looking: Option<(PathBuf, Job<bool>)>,
    said: Option<(PathBuf, bool, Instant)>,
}

impl NameLook {
    /// False while it is not known: creating the project looks again.
    pub(crate) fn taken(&mut self, ctx: &egui::Context, parent: &Path, folder: PathBuf) -> bool {
        if !parent.is_absolute() {
            return false;
        }
        self.take(Duration::ZERO);
        let known = self.said.as_ref().filter(|(at, ..)| *at == folder);
        let (new, old) = (
            known.is_none(),
            known.is_some_and(|(.., at)| at.elapsed() > FRESH),
        );
        // One look at a time, or each key would leave a thread behind on a silent disk.
        if self.looking.is_none() && (new || old) {
            let at = folder.clone();
            let look = Job::on(ctx, parent, move || Ok(at.exists()));
            self.looking = Some((folder.clone(), look));
            if new {
                self.take(glance());
            }
        }
        (self.said.as_ref()).is_some_and(|(at, taken, _)| *at == folder && *taken)
    }

    fn take(&mut self, limit: Duration) {
        let answer = (self.looking.as_ref()).and_then(|(_, job)| job.settle(limit));
        if let Some(answer) = answer
            && let Some((folder, _)) = self.looking.take()
        {
            self.said = Some((folder, answer.unwrap_or(false), Instant::now()));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::reach::{
        GLANCE,
        tests::{Away, profile},
    };

    #[test]
    fn a_name_is_looked_up_once_at_a_time_and_the_last_one_counts() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        profile(root.path(), &["parent"], "parent")?;
        let parent = root.path().join("parent");
        std::fs::create_dir(parent.join("taken"))?;
        let ctx = egui::Context::default();
        let mut look = NameLook::default();
        assert!(look.taken(&ctx, &parent, parent.join("taken")));
        assert!(!look.taken(&ctx, &parent, parent.join("free")));
        // What is known is not asked for with every frame.
        assert!(look.looking.is_none() && !look.taken(&ctx, &parent, parent.join("free")));
        assert!(look.looking.is_none());

        GLANCE.set(Duration::ZERO);
        let away = Away::new(&parent)?;
        for name in ["t", "ta", "tak", "take", "taken"] {
            assert!(!look.taken(&ctx, &parent, parent.join(name)));
            let (asked, _) = look.looking.as_ref().unwrap();
            assert!(asked.ends_with("t"), "{asked:?}");
        }
        away.end()?;
        let until = Instant::now() + Duration::from_secs(60);
        while !look.taken(&ctx, &parent, parent.join("taken")) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}
