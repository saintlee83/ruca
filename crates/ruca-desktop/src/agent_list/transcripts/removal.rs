//! Only an individual, closed transcript may move to the system trash. An
//! imported conversation and a provider's shared database are separate data.
use super::{File, Root, Row, log, parse, wanted};
use crate::{Desktop, controls, egui, job::Job, right_sidebar::put_back::Bin, toast};
use std::{
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

struct Snapshot {
    handle: same_file::Handle,
    size: u64,
    modified: SystemTime,
}

fn changed() -> io::Error {
    io::Error::other(
        "The session log changed or moved. Review its current file before trying again.",
    )
}

impl Snapshot {
    fn read(path: &Path, roots: &[Root], agent: &str, session: &str) -> io::Result<Self> {
        if !log::readable(path)
            || !path.is_absolute()
            || !path.symlink_metadata()?.is_file()
            || path.canonicalize()? != path
        {
            return Err(changed());
        }
        let kind = roots
            .iter()
            .find_map(|(name, root)| {
                if *name != agent {
                    return None;
                }
                let root = root.canonicalize().ok()?;
                let relative = path.strip_prefix(root).ok()?;
                let parts: Vec<_> = relative
                    .iter()
                    .map(|part| part.to_str().map(str::to_owned))
                    .collect::<Option<_>>()?;
                (!parts.is_empty()
                    && (1..=parts.len()).all(|end| wanted(name, &parts[..end], end != parts.len())))
                .then_some(*name)
            })
            .ok_or_else(changed)?;
        let handle = same_file::Handle::from_path(path)?;
        let metadata = handle.as_file().metadata()?;
        let (modified, size) = (metadata.modified()?, metadata.len());
        let file = File {
            agent: kind,
            path: path.to_owned(),
            size,
            modified,
            stored: None,
        };
        if !parse::row(&file)?.is_some_and(|row| row.session == session && row.agent == agent) {
            return Err(changed());
        }
        Ok(Self {
            handle,
            size,
            modified,
        })
    }
}

pub(crate) struct Removal {
    row: Row,
    path: PathBuf,
    checking: Option<Job<Snapshot>>,
    ready: Option<Snapshot>,
    moving: Option<Job<()>>,
    why: Option<String>,
}

impl Desktop {
    pub(crate) fn review_transcript_removal(&mut self, ctx: &egui::Context, row: Row) {
        let Some(path) = row.log.clone() else { return };
        if self.agent_list.removal.is_some() || self.open_marks(ctx, true).of(&row).is_some() {
            toast::warning(ctx, "Close the session before moving its log to the trash.");
            return;
        }
        let roots = self.agent_list.scan.roots.clone();
        let (read, agent, session) = (path.clone(), row.agent.clone(), row.session.clone());
        let checking = Job::start(ctx, move || Snapshot::read(&read, &roots, &agent, &session));
        self.agent_list.removal = Some(Removal {
            row,
            path,
            checking: Some(checking),
            ready: None,
            moving: None,
            why: None,
        });
    }

    pub(crate) fn transcript_removal(&mut self, ctx: &egui::Context) {
        let Some(mut question) = self.agent_list.removal.take() else {
            return;
        };
        if let Some(result) = question.moving.as_ref().and_then(Job::poll) {
            match result {
                Ok(()) => toast::info(ctx, "Moved the session log to the trash."),
                Err(error) => toast::warning(ctx, error.to_string()),
            }
            self.agent_list.scan.again();
            self.agent_list.index.again();
            self.agent_list.again();
            return;
        }
        if let Some(result) = question.checking.as_ref().and_then(Job::poll) {
            question.checking = None;
            match result {
                Ok(found) => question.ready = Some(found),
                Err(error) => question.why = Some(error.to_string()),
            }
        }
        let busy = question.moving.is_some();
        let mut cancel = false;
        let mut confirm = false;
        let modal=egui::Modal::new("trash-session-log".into()).frame(controls::dialog_frame(ctx)).show(ctx,|ui|{
            controls::dialog_width(ui,470.);
            ui.heading("Move this session log to the trash?");
            controls::dialog_body(ui,125.,|ui|{
                ui.strong(crate::chat::hidden::reveal(&question.row.title));
                ui.monospace(crate::chat::hidden::reveal(&question.path.display().to_string()));
                ui.label(format!("{} · {}",question.row.agent, question.row.session));
                if let Some(found)=&question.ready {ui.weak(format!("{} bytes",found.size));}
                ui.label("The agent may no longer be able to resume this conversation. Check that you closed it in other apps. Ruca keeps imported chats and other files.");
                if let Some(why)=&question.why {ui.colored_label(crate::theme::palette(ctx).destructive,why);}
            });
            ui.horizontal_wrapped(|ui|{
                cancel=controls::ghost_button(ui,!busy,"Cancel").clicked();
                confirm=controls::destructive_button(ui,!busy && question.ready.is_some(),"Move log to trash").clicked();
                if busy || question.checking.is_some(){ui.spinner();}
            });
        });
        if !busy && (cancel || modal.should_close()) {
            return;
        }
        if confirm && let Some(found) = question.ready.take() {
            if self.open_marks(ctx, true).of(&question.row).is_some() {
                question.why = Some("This session was opened. Its log stays in place.".into());
            } else {
                let roots = self.agent_list.scan.roots.clone();
                let (path, agent, session) = (
                    question.path.clone(),
                    question.row.agent.clone(),
                    question.row.session.clone(),
                );
                let sessions = self.sessions.clone();
                let bin = self.bin.clone();
                question.moving = Some(Job::start(ctx, move || {
                    let mut copy = sessions.chats()?.outside()?;
                    if let Some(index) = copy.as_mut()
                        && !index.begin(&sessions)?
                    {
                        return Err(io::Error::other(
                            "The search index is being updated. Try again when it finishes.",
                        ));
                    }
                    let now = Snapshot::read(&path, &roots, &agent, &session)?;
                    move_log(&path, found, now, bin)?;
                    if let Some(index) = copy.as_mut() {
                        let mut remove = || -> io::Result<()> {
                            let known = index.files()?;
                            if let Some(record) = path.to_str().and_then(|s| known.get(s))
                                && record.agent == agent
                                && record.session == session
                            {
                                index.remove([record])?;
                                index.forget()?;
                            }
                            Ok(())
                        };
                        remove().map_err(|_|io::Error::other("The log moved to the trash. Clear search data to remove its remaining search copy."))?;
                    }
                    Ok(())
                }));
            }
        }
        self.agent_list.removal = Some(question);
    }
}

fn move_log(path: &Path, reviewed: Snapshot, now: Snapshot, bin: Bin) -> io::Result<()> {
    if reviewed.handle != now.handle
        || reviewed.size != now.size
        || reviewed.modified != now.modified
    {
        return Err(changed());
    }
    let parent = path.parent().ok_or_else(changed)?;
    let dir = cap_std::fs::Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
    drop(now);
    bin(&dir, path, Some(reviewed.handle)).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn moving_one_closed_log_rechecks_the_session_and_keeps_changed_files() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let logs = root.join("logs");
        let session = ruca_sessions::Uuid::new_v4().to_string();
        let make = |text| super::super::tests::claude(&logs, &session, &root, text);
        let path = make("One");
        let review = || Snapshot::read(&path, &[("claude", logs.clone())], "claude", &session);
        assert!(
            Snapshot::read(&path, &[("claude", root.join("other"))], "claude", &session).is_err()
        );
        assert!(Snapshot::read(&path, &[("claude", logs.clone())], "claude", "wrong").is_err());
        let review1 = review()?;
        make("More text");
        let bin: Bin = Arc::new(|_, _, _| panic!("nothing moves"));
        assert!(move_log(&path, review1, review()?, bin).is_err());
        let out = root.join("aside");
        let destination = out.clone();
        let bin: Bin = Arc::new(move |_, source, expected| {
            drop(expected);
            std::fs::rename(source, &destination)?;
            Ok(Arc::new(|_| Ok(())))
        });
        move_log(&path, review()?, review()?, bin)?;
        assert!(out.is_file() && !path.exists());
        Ok(())
    }
}
