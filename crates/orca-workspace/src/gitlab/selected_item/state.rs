//! Close or reopen one existing merge request. Report only the verified end state.
use super::{Binding, GitLab, Method, Resource, Value, invalid, io, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MrState {
    Opened,
    Closed,
}
impl MrState {
    fn read(mr: &Value) -> io::Result<Self> {
        match mr["state"].as_str() {
            Some("opened") => Ok(Self::Opened),
            Some("closed") => Ok(Self::Closed),
            _ => Err(invalid(
                "Only an open or closed merge request can change state",
            )),
        }
    }
    fn event(self) -> &'static str {
        match self {
            Self::Opened => "reopen",
            Self::Closed => "close",
        }
    }
}
impl Binding {
    pub fn update_mr_state(
        &self,
        project: u64,
        iid: u64,
        state: MrState,
        guard: impl Fn() -> io::Result<()>,
        invalidate: impl FnOnce(),
    ) -> io::Result<()> {
        self.0
            .api
            .change_mr_state(project, iid, state, guard, invalidate)
            .map(|_| ())
    }
}
impl GitLab {
    pub fn owner_update_mr_state(&mut self, selector: &str, close: bool) -> io::Result<Value> {
        if self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select an authenticated GitLab account to change merge request state",
            ));
        }
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.change_mr_state(
            project,
            iid,
            if close {
                MrState::Closed
            } else {
                MrState::Opened
            },
            || Ok(()),
            || {},
        )
    }
    fn change_mr_state(
        &self,
        project: u64,
        iid: u64,
        state: MrState,
        check: impl Fn() -> io::Result<()>,
        invalidate: impl FnOnce(),
    ) -> io::Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let read = || self.checked_mr(project, iid, &check);
        let before = read()?;
        let initial = MrState::read(&before)?;
        check()?;
        if initial == state {
            return Ok(before);
        }
        let now = read()?;
        let same = |other: &Value| other["id"] == before["id"] && other["sha"] == before["sha"];
        if !same(&now) || MrState::read(&now)? != initial {
            return Err(invalid(
                "The merge request changed. Refresh before changing its state",
            ));
        }
        check()?;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "GitLab state change preflight expired",
            ));
        }
        let write = self.object(
            Method::PUT,
            &["merge_requests", &iid.to_string()],
            Some(json!({"state_event":state.event()})),
        );
        invalidate();
        let unconfirmed = || {
            io::Error::other(
                "GitLab did not confirm the merge request state. Refresh before retrying",
            )
        };
        // A missing response may follow a completed write. Read again, without repeating the PUT.
        match write {
            Ok(receipt) => {
                self.card(&receipt, project, Resource::MergeRequest, iid)
                    .map_err(|_| unconfirmed())?;
                if !same(&receipt) || MrState::read(&receipt).ok() != Some(state) {
                    return Err(unconfirmed());
                }
            }
            Err(e)
                if e.get_ref()
                    .is_some_and(|cause| cause.is::<reqwest::Error>()) => {}
            Err(e) => return Err(e),
        }
        let after = read().map_err(|_| unconfirmed())?;
        check()?;
        if !same(&after) || MrState::read(&after)? != state {
            return Err(unconfirmed());
        }
        Ok(after)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merged_and_locked_are_never_accepted_as_closed() {
        for value in ["merged", "locked", "open", ""] {
            assert!(MrState::read(&json!({"state":value})).is_err());
        }
        for (value, event) in [("opened", "reopen"), ("closed", "close")] {
            assert_eq!(
                MrState::read(&json!({"state":value})).unwrap().event(),
                event
            );
        }
    }
}
