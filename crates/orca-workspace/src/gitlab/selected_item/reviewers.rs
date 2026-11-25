//! Replace only the reviewer's field of the pinned merge request. A lost write response is
//! reconciled from the provider without automatically submitting a second update.
use super::{Binding, GitLab, Method, Resource, Value, details, invalid, io, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

fn requested(ids: &[u64]) -> io::Result<BTreeSet<u64>> {
    if ids == [0] {
        return Ok(BTreeSet::new());
    }
    let set: BTreeSet<_> = ids.iter().copied().collect();
    if ids.len() > 100
        || set.len() != ids.len()
        || ids.iter().any(|v| *v == 0 || *v > 9_007_199_254_740_991)
    {
        return Err(invalid(
            "Supply up to 100 distinct positive GitLab reviewer IDs, or clear the list",
        ));
    }
    Ok(set)
}
fn current(mr: &Value) -> io::Result<(BTreeSet<u64>, Vec<Value>)> {
    let rows = mr["reviewers"]
        .as_array()
        .filter(|r| r.len() <= 100)
        .ok_or_else(|| invalid("Cannot verify the GitLab reviewer list"))?;
    let mut ids = BTreeSet::new();
    let mut users = Vec::with_capacity(rows.len());
    for r in rows {
        let id = r["id"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= 9_007_199_254_740_991)
            .ok_or_else(|| invalid("Missing GitLab reviewer ID"))?;
        if !ids.insert(id) {
            return Err(invalid("Duplicate GitLab reviewer ID"));
        }
        let user = details::user(r).ok_or_else(|| invalid("Missing GitLab reviewer identity"))?;
        users.push(user);
    }
    if serde_json::to_vec(&users)?.len() > 512 * 1024 {
        return Err(invalid("GitLab reviewer result is too large"));
    }
    Ok((ids, users))
}
impl Binding {
    pub fn update_reviewers(
        &self,
        project: u64,
        iid: u64,
        ids: &[u64],
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<Vec<Value>> {
        self.0
            .api
            .reviewers_checked(project, iid, ids, check)
            .map(|(_, users)| users)
    }
}
impl GitLab {
    pub fn owner_update_reviewers(&mut self, selector: &str, ids: &[u64]) -> io::Result<Value> {
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.reviewers_checked(project, iid, ids, || Ok(()))
            .map(|(mr, _)| mr)
    }
    fn reviewers_checked(
        &self,
        project: u64,
        iid: u64,
        ids: &[u64],
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<(Value, Vec<Value>)> {
        let want = requested(ids)?;
        let deadline = Instant::now() + Duration::from_secs(75);
        let guard = || {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "GitLab reviewer update timed out",
                ));
            }
            check()
        };
        let read = || self.checked_mr(project, iid, &guard);
        let before = read()?;
        let (initial, _) = current(&before)?;
        let same = |v: &Value| before["id"] == v["id"] && before["sha"] == v["sha"];
        for id in want.difference(&initial) {
            guard()?;
            let member = self.object(Method::GET, &["members", "all", &id.to_string()], None)?;
            if member["id"] != *id
                || details::user(&member).is_none()
                || member["state"].as_str().is_some_and(|v| v != "active")
            {
                return Err(invalid(
                    "The selected reviewer is not an active project member",
                ));
            }
        }
        let now = read()?;
        let (actual, users) = current(&now)?;
        guard()?;
        if !same(&now) || actual != initial {
            return Err(invalid(
                "The merge request or reviewers changed; refresh the list",
            ));
        }
        if actual == want {
            return Ok((now, users));
        }
        let send_error = match self.object(
            Method::PUT,
            &["merge_requests", &iid.to_string()],
            Some(json!({"reviewer_ids":want})),
        ) {
            Ok(_) => None,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied
                        | io::ErrorKind::NotFound
                        | io::ErrorKind::AlreadyExists
                        | io::ErrorKind::InvalidInput
                ) =>
            {
                return Err(e);
            }
            Err(e) => Some(e),
        };
        let after = read()?;
        let (actual, users) = current(&after)?;
        guard()?;
        if !same(&after) || actual != want {
            return Err(send_error.unwrap_or_else(|| {
                invalid("GitLab did not confirm the requested reviewers; refresh before retrying")
            }));
        }
        Ok((after, users))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clear_is_explicit_and_foreign_fields_are_not_returned() {
        assert_eq!(requested(&[]).unwrap(), requested(&[0]).unwrap());
        for ids in [&[0, 7][..], &[42, 42][..], &[9_007_199_254_740_992][..]] {
            assert!(requested(ids).is_err());
        }
        let r = json!({"reviewers":[{"id":6,"username":"alice","email":"not-shared","access_level":40,"state":null}]});
        assert_eq!(
            current(&r).unwrap().1,
            vec![json!({"id":6,"username":"alice","name":null,"avatarUrl":"","state":null})]
        );
        assert!(current(&json!({"reviewers":[r["reviewers"][0],r["reviewers"][0]]})).is_err());
        assert!(current(&json!({})).is_err());
    }
}
