//! Orca's one remote action and the menus beside it. They hold what the place of the branch next
//! to its remote allows, and nothing that could only fail.
use super::*;
use ruca_workspace::index::remote::{Bring, force::Counterpart};

pub(super) const PUSH: Operation = Operation::Push {
    force_with_lease: false,
};
pub(super) const FORCE: Operation = Operation::Push {
    force_with_lease: true,
};
const PULL: Operation = Operation::Update(Bring::Configured);

type Action = (&'static str, Vec<Operation>);

#[derive(Clone, Copy, Default)]
pub(super) struct Standing {
    pub detached: bool,
    /// The name of what Git stopped in the middle of.
    pub paused: Option<&'static str>,
    pub upstream: bool,
    pub ahead: usize,
    pub behind: usize,
    /// Only looked for where it matters.
    pub there: Counterpart,
}

impl Standing {
    fn rewritten(&self) -> bool {
        matches!(
            self.there,
            Counterpart::Rewritten | Counterpart::RewrittenDefault
        )
    }

    /// Whether it matters what the remote has.
    pub fn differs(&self) -> bool {
        let even = self.upstream && self.ahead == 0 && self.behind == 0;
        !even && self.held().is_none()
    }

    /// Why nothing can be pushed or pulled now, if so.
    fn held(&self) -> Option<String> {
        match self.paused {
            Some(name) => Some(format!(
                "Finish or abort the {} before you push or pull",
                name.to_lowercase()
            )),
            None if self.detached => Some("Check out a branch before pushing commits".into()),
            None => None,
        }
    }

    /// The button: what it is called, what it does and why it is this one.
    pub fn primary(&self) -> (&'static str, Vec<Operation>, String) {
        let (ahead, behind) = (self.ahead, self.behind);
        let fetch = |why: String| ("Fetch", vec![Operation::Fetch], why);
        if let Some(why) = self.held() {
            return fetch(why);
        }
        let both = ahead > 0 || !self.upstream;
        match self.there {
            Counterpart::Rewritten if both => {
                let why = "The remote still has the commits from before you rewrote them";
                return ("Force Push…", vec![FORCE], why.into());
            }
            Counterpart::RewrittenDefault if both => {
                return fetch("You rewrote commits that the remote's default branch has".into());
            }
            _ => {}
        }
        match (self.upstream, ahead > 0, behind > 0) {
            (false, ..) => {
                let why = "Publish the branch to its remote";
                ("Publish Branch", vec![PUSH], why.into())
            }
            (_, true, true) => {
                let why = format!("{behind} to pull and {ahead} to push");
                ("Sync", vec![PULL, PUSH], why)
            }
            (_, false, true) => ("Pull", vec![PULL], format!("{behind} commits to pull")),
            (_, true, false) => ("Push", vec![PUSH], format!("{ahead} commits to push")),
            _ => fetch("Up to date with its upstream".into()),
        }
    }

    /// The rest of what can be done with the remote.
    pub fn menu(&self) -> Vec<Action> {
        let free = self.held().is_none();
        let ahead = free && self.upstream && self.ahead > 0 && !self.rewritten();
        let known = self.upstream || self.there != Counterpart::None;
        let primary = self.primary().0;
        [
            ("Push", vec![PUSH], ahead && self.behind == 0),
            ("Force Push…", vec![FORCE], free && self.rewritten()),
            ("Pull", vec![PULL], free && known),
            ("Sync", vec![PULL, PUSH], ahead),
            ("Fetch", vec![Operation::Fetch], true),
        ]
        .into_iter()
        .filter(|(label, _, applies)| *applies && *label != primary)
        .map(|(label, operations, _)| (label, operations))
        .collect()
    }

    /// Whether the branch can be rebased onto its base.
    pub fn rebases(&self) -> bool {
        self.held().is_none()
    }

    /// What can follow a commit, or why nothing can.
    pub fn after_commit(&self) -> Result<Vec<Action>, String> {
        if let Some(why) = self.held() {
            return Err(why);
        }
        if self.there == Counterpart::RewrittenDefault {
            return Err("You rewrote commits that the remote's default branch has".into());
        }
        if self.there == Counterpart::Rewritten {
            return Ok(vec![("Commit & Force Push…", vec![FORCE])]);
        }
        if !self.upstream {
            return Err("Publish the branch first to push commits".into());
        }
        let push = (self.behind == 0).then(|| ("Commit & Push", vec![PUSH]));
        Ok(push
            .into_iter()
            .chain([("Commit & Sync", vec![PULL, PUSH])])
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(actions: Vec<Action>) -> String {
        let labels: Vec<_> = actions.into_iter().map(|(label, _)| label).collect();
        labels.join(", ")
    }

    #[test]
    fn only_what_the_branch_can_do_now_is_offered() {
        let even = Standing {
            upstream: true,
            there: Counterpart::Shared,
            ..Default::default()
        };
        let own = Counterpart::Rewritten;
        let default = Counterpart::RewrittenDefault;
        for (standing, primary, menu, commit) in [
            (even, "Fetch", "Pull", "Commit & Push, Commit & Sync"),
            (
                Standing { ahead: 1, ..even },
                "Push",
                "Pull, Sync, Fetch",
                "Commit & Push, Commit & Sync",
            ),
            (
                Standing { behind: 1, ..even },
                "Pull",
                "Fetch",
                "Commit & Sync",
            ),
            (
                Standing {
                    ahead: 1,
                    behind: 1,
                    ..even
                },
                "Sync",
                "Pull, Fetch",
                "Commit & Sync",
            ),
            (
                Standing {
                    ahead: 2,
                    behind: 1,
                    there: own,
                    ..even
                },
                "Force Push…",
                "Pull, Fetch",
                "Commit & Force Push…",
            ),
            // The commits were only taken off, which a pull undoes.
            (
                Standing {
                    behind: 1,
                    there: own,
                    ..even
                },
                "Pull",
                "Force Push…, Fetch",
                "Commit & Force Push…",
            ),
            (
                Standing {
                    ahead: 1,
                    behind: 1,
                    there: default,
                    ..even
                },
                "Fetch",
                "Force Push…, Pull",
                "",
            ),
            (Standing::default(), "Publish Branch", "Fetch", ""),
            (
                Standing {
                    there: Counterpart::Shared,
                    ..Default::default()
                },
                "Publish Branch",
                "Pull, Fetch",
                "",
            ),
            (
                Standing {
                    detached: true,
                    ..Default::default()
                },
                "Fetch",
                "",
                "",
            ),
            (
                Standing {
                    paused: Some("Rebase"),
                    detached: true,
                    there: own,
                    ahead: 1,
                    behind: 1,
                    upstream: true,
                },
                "Fetch",
                "",
                "",
            ),
        ] {
            assert_eq!(standing.primary().0, primary);
            assert_eq!(labels(standing.menu()), menu, "{primary}");
            let after = standing.after_commit().unwrap_or_default();
            assert_eq!(labels(after), commit, "{primary}");
        }
    }
}
