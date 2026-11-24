use super::positive;
use crate::{github, invalid};
use serde_json::Value;
use std::{collections::BTreeSet, io};
#[derive(Debug)]
pub(super) struct MembershipError(pub &'static str, &'static str);
impl std::fmt::Display for MembershipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for MembershipError {}
fn issue(reason: &'static str, message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, MembershipError(reason, message))
}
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
                if !s.open {
                    return Err(issue("stack_parent_closed", "Closed GitHub stack"));
                }
                if s.pulls.contains(&review) {
                    Ok(Some(s))
                } else {
                    Err(invalid("Closed or inconsistent GitHub stack"))
                }
            }
            Some(rows) if rows.len() > 1 => Err(issue(
                "stack_parent_multiple_stacks",
                "Ambiguous GitHub stack membership",
            )),
            _ => Err(invalid("Invalid GitHub stack list")),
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
    let child_stack = child.map(|n| Stack::find(a, n)).transpose()?.flatten();
    classify(parent, child, parent_stack, child_stack)
}

fn classify(
    parent: u64,
    child: Option<u64>,
    parent_stack: Option<Stack>,
    child_stack: Option<Stack>,
) -> io::Result<Registration> {
    if let Some(child) = child
        && let Some(c) = child_stack
    {
        if let Some(p) = parent_stack
            && p.number == c.number
            && p.pulls == c.pulls
            && p.pulls.windows(2).any(|w| w == [parent, child])
        {
            return Ok(Registration::Existing(p.number));
        }
        return Err(issue(
            "stack_conflict",
            "The child already belongs to a different stack position",
        ));
    }
    match parent_stack {
        Some(p) if p.pulls.last() == Some(&parent) => Ok(Registration::Append(p.number)),
        None => Ok(Registration::New),
        _ => Err(issue(
            "stack_parent_not_top",
            "The parent review must be at the top of its open GitHub stack",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registration_preserves_exact_adjacency_when_rerunning_a_finished_chain() {
        let stack = |n, ids: &[u64]| {
            Some(Stack {
                number: n,
                open: true,
                pulls: ids.to_vec(),
            })
        };
        assert_eq!(
            classify(2, Some(3), stack(9, &[1, 2, 3, 4]), stack(9, &[1, 2, 3, 4])).unwrap(),
            Registration::Existing(9)
        );
        assert_eq!(
            classify(2, None, stack(9, &[1, 2]), None).unwrap(),
            Registration::Append(9)
        );
        assert_eq!(classify(2, Some(3), None, None).unwrap(), Registration::New);
        assert!(classify(2, Some(3), stack(9, &[1, 2, 4]), None).is_err());
        assert!(classify(2, Some(3), stack(9, &[2, 3]), stack(10, &[2, 3])).is_err());
        assert!(classify(2, Some(3), stack(9, &[2, 3]), stack(9, &[3, 2])).is_err());
        assert!(classify(2, Some(3), None, stack(9, &[3])).is_err());
    }
    #[test]
    fn malformed_stack_records_cannot_be_treated_as_absent() {
        let valid = json!({"number":12,"open":true,"pull_requests":[{"number":1},{"number":2}]});
        assert_eq!(Stack::parse(&valid).unwrap().pulls, vec![1, 2]);
        for (key, val) in [
            ("number", json!(0)),
            ("open", json!("open")),
            ("pull_requests", json!([])),
            ("pull_requests", json!([{"number":1},{"number":1}])),
            ("pull_requests", json!([{"number":1},{}])),
        ] {
            let mut bad = valid.clone();
            bad[key] = val;
            assert!(Stack::parse(&bad).is_err());
        }
    }
}

pub(super) fn apply(
    a: &github::ReviewStackApi,
    plan: Registration,
    parent: u64,
    child: u64,
) -> io::Result<u64> {
    let number;
    let (segments, ids) = match plan {
        Registration::Existing(n) => return Ok(n),
        Registration::New => (vec!["stacks"], vec![parent, child]),
        Registration::Append(n) => {
            number = n.to_string();
            (vec!["stacks", &number, "add"], vec![child])
        }
    };
    let response = Stack::parse(&a.json(
        &segments,
        &[],
        Some(serde_json::json!({"pull_requests":ids})),
    )?)?;
    if !response.open
        || !response.pulls.windows(2).any(|w| w == [parent, child])
        || matches!(plan,Registration::Append(n) if n!=response.number)
    {
        return Err(invalid(
            "GitHub did not confirm the requested stack membership",
        ));
    }
    Ok(response.number)
}
