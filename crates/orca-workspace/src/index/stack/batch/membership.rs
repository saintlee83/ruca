use super::positive;
use crate::{github, invalid};
use serde_json::Value;
use std::{collections::BTreeSet, io};
pub(super) struct Stack {
    pub(super) number: u64,
    pub(super) open: bool,
    pub(super) pulls: Vec<u64>,
}
impl Stack {
    pub(super) fn parse(v: &Value) -> io::Result<Self> {
        let number = positive(&v["number"])?;
        let open = v["open"]
            .as_bool()
            .ok_or_else(|| invalid("Invalid stack state"))?;
        let entries = v["pull_requests"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 1024)
            .ok_or_else(|| invalid("Invalid pull requests in stack"))?;
        let pulls = entries
            .iter()
            .map(|v| positive(&v["number"]))
            .collect::<io::Result<Vec<_>>>()?;
        if pulls.iter().collect::<BTreeSet<_>>().len() != pulls.len() {
            return Err(invalid("Repeated pull request in stack"));
        }
        Ok(Self {
            number,
            open,
            pulls,
        })
    }
    fn find(a: &github::ReviewStackApi, review: u64) -> io::Result<Option<Self>> {
        let v = a.json(&["stacks"], &[("pull_request", &review.to_string())], None)?;
        match v.as_array().map(Vec::as_slice) {
            Some([]) => Ok(None),
            Some([row]) => {
                let s = Self::parse(row)?;
                if s.open && s.pulls.contains(&review) {
                    Ok(Some(s))
                } else {
                    Err(invalid("Closed or inconsistent GitHub stack"))
                }
            }
            _ => Err(invalid("Ambiguous GitHub stack membership")),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Registration {
    Existing(u64),
    Append(u64),
    New,
}
pub(super) fn registration(
    a: &github::ReviewStackApi,
    parent: u64,
    child: Option<u64>,
) -> io::Result<Registration> {
    let parent_stack = Stack::find(a, parent)?;
    if let Some(child) = child
        && let Some(c) = Stack::find(a, child)?
    {
        if let Some(p) = parent_stack
            && p.number == c.number
            && p.pulls == c.pulls
            && p.pulls.windows(2).any(|w| w == [parent, child])
        {
            return Ok(Registration::Existing(p.number));
        }
        return Err(invalid(
            "The child already belongs to a different stack position",
        ));
    }
    match parent_stack {
        Some(p) if p.pulls.last() == Some(&parent) => Ok(Registration::Append(p.number)),
        None => Ok(Registration::New),
        _ => Err(invalid(
            "The parent review must be at the top of its open GitHub stack",
        )),
    }
}
