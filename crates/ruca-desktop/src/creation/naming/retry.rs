//! A workspace that could not be named: why, as its card shows it, and to try again.
use super::*;
use crate::sidebar::saves::AfterSave;
use ruca_workspace::{Project, Workspace, workspace_meta::Metadata};

/// The first message of the chats in `folder` that says what the work is, where Ruca did not
/// keep the one it tried to name the workspace after.
pub(super) fn first_work(
    sessions: &ruca_sessions::Store,
    folder: &Path,
) -> io::Result<Option<String>> {
    const MOST: u16 = 16;
    let chats = sessions.chats()?;
    for chat in chats.list_in(folder)?.iter().rev() {
        let turns = chats.history(chat.id, Some(u64::from(MOST) + 1), MOST)?;
        let mut said = turns.into_iter().rev().map(|turn| turn.prompt);
        if let Some(first) = said.find(|prompt| tells_work(prompt)) {
            return Ok(Some(first.chars().take(4000).collect()));
        }
    }
    Ok(None)
}

impl Desktop {
    /// Why the workspace still has the name Ruca made up, and whether it is being named again.
    pub(crate) fn unnamed(
        &self,
        project: &Project,
        workspace: &Workspace,
        meta: Option<&Metadata>,
    ) -> Option<(&str, bool)> {
        let details = self.workspace_details(project, &workspace.path)?;
        let why = details.unnamed.as_deref()?;
        // Turned off, nothing is named. And the user can have named it since that was read.
        if !self.settings.workspace_auto_name || meta.is_some_and(|m| m.name.is_some()) {
            return None;
        }
        Some((
            why,
            locked(&self.workspace_naming.busy).contains(&workspace.path),
        ))
    }

    /// The user's Try again: one more request.
    pub(crate) fn name_again(&mut self, ctx: &egui::Context, folder: PathBuf) {
        let mut waiting = self.waiting_setups.iter();
        if waiting.any(|w| w.target.workspace.path == folder) {
            toast::info(ctx, "This workspace is still being set up. Try again then.");
            return;
        }
        let agent = self.commit_agent_in(self.rules_in(&folder));
        let first = First::Again(self.sessions.clone(), folder);
        let request = self.name_request(first, agent, vec![]);
        let job = Job::start(ctx, move || request.run());
        self.workspace_naming.jobs.push(job);
    }

    /// The user is fine with the name Ruca made up, so nothing replaces it any more.
    pub(crate) fn keep_made_up_name(&mut self, project: Project, folder: PathBuf) {
        let row = self.listings.get_mut(&project.path);
        if let Some(details) = row.and_then(|row| row.details.get_mut(&folder)) {
            details.unnamed = None;
        }
        locked(&self.workspace_naming.told).remove(&folder);
        self.save_change(AfterSave::Rows(project), move |store| {
            Target::made_up(store, &folder).map_or(Ok(()), |kept| kept.dismiss(store).map(drop))
        });
    }
}
