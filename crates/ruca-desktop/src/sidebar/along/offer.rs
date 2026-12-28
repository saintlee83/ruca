//! The branch that a deletion can take along: one whose commits are all in the project's base,
//! one that GitHub merged by a squash or a rebase, or any other on the user's word.
use super::*;
use ruca_workspace::lineage::branch::{MergedBranch, Pull, UnmergedBranch};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Offer {
    Merged(MergedBranch),
    Unmerged(UnmergedBranch),
}

impl Offer {
    /// The branch of the worktree at `path`, as Git here knows it. Off the UI thread.
    pub fn find(
        store: &crate::Store,
        project: &Project,
        path: &Path,
        branch: Option<&str>,
        head: Option<&str>,
    ) -> Option<Self> {
        let (branch, head) = (branch?, head?);
        // What Git cannot tell is not offered.
        let merged = store.merged_branch(project, branch, head, Some(path));
        merged.ok()?.map(Self::Merged).or_else(|| {
            let other = store.unmerged_branch(project, branch, head, Some(path));
            other.ok()?.map(Self::Unmerged)
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Merged(b) => &b.name,
            Self::Unmerged(b) => &b.name,
        }
    }

    pub fn head(&self) -> &str {
        match self {
            Self::Merged(b) => &b.head,
            Self::Unmerged(b) => &b.head,
        }
    }

    /// What has to happen before it can go.
    pub fn first(&self) -> Option<&str> {
        match self {
            Self::Merged(b) => b.first.as_deref(),
            Self::Unmerged(b) => b.first.as_deref(),
        }
    }

    /// Whether its work is in the project without it.
    pub fn landed(&self) -> bool {
        match self {
            Self::Merged(_) => true,
            Self::Unmerged(b) => b.was_merged(),
        }
    }

    /// The branch, when it is GitHub that can tell whether it was merged.
    pub fn asks(&self) -> Option<&UnmergedBranch> {
        match self {
            Self::Unmerged(b) if b.first.is_none() && b.pull == Pull::Asked => Some(b),
            _ => None,
        }
    }

    pub fn answer(&mut self, pull: Pull) {
        if let Self::Unmerged(b) = self {
            b.pull = pull;
        }
    }

    /// Why it can go, or stays.
    pub fn why(&self) -> String {
        let last = &self.head()[..self.head().len().min(7)];
        let (mut text, logged) = match self {
            Self::Merged(b) => {
                let base = &b.base;
                let text = format!("{base} has all its commits. The last one is {last}.");
                (text, b.logged)
            }
            Self::Unmerged(b) => {
                let commits = plural(b.beyond as usize, "commit", "commits");
                let stays = "It stays unless you tick this";
                let stays = format!("{stays}: {} does not have {commits} of it", b.base);
                let text = match &b.pull {
                    Pull::Merged { number, into } => format!(
                        "Pull request #{number} was merged into {into} with exactly its last commit, {last}."
                    ),
                    Pull::Asked => format!("{stays}. Asking GitHub about its pull request…"),
                    Pull::None => format!(
                        "{stays}, and Ruca found no merged pull request in the project's GitHub repository that ends with its last one, {last}."
                    ),
                    Pull::Unknown => format!("{stays}."),
                };
                (text, b.logged)
            }
        };
        if logged > 0 {
            let commits = plural(
                logged as usize,
                "commit that was amended, rebased or reset away is",
                "commits that were amended, rebased or reset away are",
            );
            text += &format!(
                " {commits} only in its log, which goes with it. git log -g {} shows that.",
                self.name()
            );
        }
        text
    }

    /// The box for it, or why it cannot go.
    pub fn show(&self, ui: &mut Ui, also: &mut bool) {
        let name = self.name();
        if let Some(first) = self.first() {
            let text = match self {
                Self::Merged(b) => format!(
                    "{} has all commits of the branch {name}, but it cannot go yet: {first}.",
                    b.base
                ),
                Self::Unmerged(_) => format!("The branch {name} stays: {first}."),
            };
            return quiet(ui, text);
        }
        // First, so that it keeps its place and the keyboard when GitHub answers.
        let label = if self.landed() {
            format!("Also delete the branch {name}")
        } else {
            format!("Delete the branch {name} anyway")
        };
        ui.checkbox(also, label);
        quiet(ui, self.why());
        let b = match self {
            Self::Unmerged(b) if !b.was_merged() => b,
            _ => return,
        };
        if b.lost == 0 {
            return quiet(
                ui,
                "Another branch, a tag, a stash or a remote branch as it was last fetched has its commits, too.",
            );
        }
        let p = theme::palette(ui.ctx());
        let red = |text: String| Label::new(RichText::new(text).size(13.0).color(p.destructive));
        let commits = plural(b.lost as usize, "commit is", "commits are");
        ui.add(red(format!("{commits} nowhere else and would be lost:")).wrap());
        for commit in &b.newest {
            let commit = crate::chat::hidden::reveal(commit);
            ui.add(red(format!("•  {commit}")).truncate());
        }
        let more = (b.lost as usize).saturating_sub(b.newest.len());
        if more > 0 {
            ui.add(red(format!("and {more} older")).wrap());
        }
    }

    /// The command that brings it back after its deletion.
    pub fn back(&self) -> String {
        let name = self.name();
        // Git allows most of what a shell acts on in a name, which can come from anyone.
        let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
        let name = if name.chars().all(plain) {
            name.to_owned()
        } else {
            format!("'{}'", name.replace('\'', "'\"'\"'"))
        };
        format!("git branch {name} {}", self.head())
    }

    /// For a worktree that is gone.
    pub fn delete(self, store: &crate::Store, project: &Project) -> Branch {
        let done = match &self {
            Self::Merged(b) => store.delete_merged_branch(project, b),
            Self::Unmerged(b) => store.delete_unmerged_branch(project, b),
        };
        match done {
            Ok(()) => Branch::Deleted(self),
            Err(e) => Branch::Refused(format!("The branch {} stays: {e}.", self.name())),
        }
    }
}
