//! The GitHub stack a pull request is in. GitHub's own record alone decides that: branches that
//! follow each other are not a stack until they are registered as one, and only GitHub knows the
//! order it merges them in.

mod actions;
pub use actions::{Change, Layer, Plan};

use super::{Header, Revision, invalid, lifecycle::Standing, repository, token};
use crate::github::{
    badges::{Outcome, outcome},
    manage::graph_operation,
};
use serde_json::{Value, json};
use std::{collections::HashSet, io, path::Path};

/// What a pull request says about its own stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub stack: u64,
    /// Counted from the bottom, from 1.
    pub position: u64,
    pub size: u64,
    /// The branch the whole stack goes into.
    pub base: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approved,
    ChangesRequested,
    Required,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub number: u64,
    /// Counted from the bottom, from 1.
    pub position: u64,
    pub title: String,
    pub standing: Standing,
    /// None when GitHub did not say.
    pub checks: Option<Outcome>,
    pub conflicting: bool,
    pub review: Option<Decision>,
}

impl Header {
    pub fn stacked(&self) -> bool {
        self.item["stack"].is_object()
    }

    pub fn place(&self) -> Option<Place> {
        let stack = &self.item["stack"];
        let place = Place {
            stack: stack["number"].as_u64().filter(|number| *number > 0)?,
            position: stack["position"].as_u64()?,
            size: stack["size"].as_u64()?,
            base: stack["base"]["ref"].as_str()?.to_owned(),
        };
        (1..=place.size).contains(&place.position).then_some(place)
    }
}

impl Member {
    fn read(entry: &Value) -> Option<Self> {
        let pull = &entry["pullRequest"];
        Some(Self {
            number: pull["number"].as_u64().filter(|number| *number > 0)?,
            position: entry["position"].as_u64()?,
            title: pull["title"].as_str()?.to_owned(),
            standing: match pull["state"].as_str()? {
                "MERGED" => Standing::Merged,
                "CLOSED" => Standing::Closed,
                "OPEN" if pull["isDraft"] == true => Standing::Draft,
                "OPEN" => Standing::Open,
                _ => return None,
            },
            checks: outcome(pull),
            conflicting: pull["mergeable"] == "CONFLICTING",
            review: match pull["reviewDecision"].as_str() {
                Some("APPROVED") => Some(Decision::Approved),
                Some("CHANGES_REQUESTED") => Some(Decision::ChangesRequested),
                Some("REVIEW_REQUIRED") => Some(Decision::Required),
                _ => None,
            },
        })
    }
}

const STACK: &str = r#"query RucaPullRequestStack($owner:String!,$repo:String!,$number:Int!){
  repository(owner:$owner,name:$repo){
    nameWithOwner
    pullRequest(number:$number){
      number
      stack{number entries(first:100){nodes{position pullRequest{
        number title state isDraft mergeable reviewDecision statusCheckRollup{state}
      }}}}
    }
  }
}"#;

impl Revision {
    /// The pull requests of `stack`, the top one first, in one request. Up to 100, without any
    /// GitHub does not describe.
    pub fn stack(&self, path: &Path, stack: u64) -> io::Result<Vec<Member>> {
        self.stack_at(&self.address(path)?, token(path)?.as_deref(), stack)
    }

    fn stack_at(&self, base: &str, token: Option<&str>, stack: u64) -> io::Result<Vec<Member>> {
        let (owner, repo) = repository(base)?
            .split_once('/')
            .ok_or_else(|| invalid("Expected a GitHub repository"))?;
        let data = graph_operation(
            base,
            STACK,
            Some("RucaPullRequestStack"),
            json!({"owner":owner,"repo":repo,"number":self.number}),
            token,
        )?;
        let repo = &data["repository"];
        let pull = &repo["pullRequest"];
        if !repo["nameWithOwner"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&self.repo))
            || pull["number"] != self.number
            || pull["stack"]["number"] != stack
        {
            return Err(invalid(
                "The pull request is not in this stack any more. Refresh it.",
            ));
        }
        let entries = pull["stack"]["entries"]["nodes"].as_array();
        let mut seen = HashSet::new();
        let mut members: Vec<_> = entries
            .ok_or_else(|| invalid("GitHub returned an incomplete stack."))?
            .iter()
            .filter_map(Member::read)
            .filter(|member| seen.insert(member.number))
            .collect();
        members.sort_by_key(|member| std::cmp::Reverse(member.position));
        Ok(members)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;

    fn item(stack: Value) -> Value {
        json!({"id":42,"number":7,"state":"open","draft":false,"stack":stack,
            "head":{"sha":"a".repeat(40),"ref":"parser","label":"owner:parser"},
            "base":{"sha":"b".repeat(40),"ref":"lexer","repo":{"full_name":"Owner/Repo"}}})
    }

    fn header(stack: Value) -> Header {
        let item = item(stack);
        Header {
            revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
            item,
            access: None,
        }
    }

    fn entry(position: u64, number: u64, changes: Value) -> Value {
        let mut pull = json!({"number":number,"title":format!("Part {position}"),"state":"OPEN",
            "isDraft":false,"mergeable":"MERGEABLE","reviewDecision":null,
            "statusCheckRollup":{"state":"SUCCESS"}});
        for (key, value) in changes.as_object().unwrap() {
            pull[key] = value.clone();
        }
        json!({"position":position,"pullRequest":pull})
    }

    fn reply(name: &str, stack: Value) -> (u16, String) {
        let pull = json!({"number":7,"stack":stack});
        let data = json!({"data":{"repository":{"nameWithOwner":name,"pullRequest":pull}}});
        (200, data.to_string())
    }

    #[test]
    fn a_pull_request_names_its_place_only_if_github_registered_a_stack() {
        assert!(!header(Value::Null).stacked() && header(Value::Null).place().is_none());
        let stack = json!({"number":3,"position":2,"size":3,"base":{"ref":"main","sha":"c"}});
        let place = Place {
            stack: 3,
            position: 2,
            size: 3,
            base: "main".into(),
        };
        assert_eq!(header(stack.clone()).place(), Some(place));
        for (key, value) in [
            ("number", json!(0)),
            ("position", json!(4)),
            ("position", json!(0)),
            ("size", Value::Null),
            ("base", json!({})),
        ] {
            let mut odd = stack.clone();
            odd[key] = value;
            // It cannot be described, but it still must not be merged as if it stood alone.
            assert!(header(odd.clone()).place().is_none() && header(odd).stacked());
        }
    }

    #[test]
    fn one_request_reads_the_order_state_and_checks_of_the_whole_stack() {
        let nodes = json!([
            entry(
                1,
                5,
                json!({"state":"MERGED","statusCheckRollup":null,"mergeable":"UNKNOWN"})
            ),
            entry(
                3,
                9,
                json!({"isDraft":true,"statusCheckRollup":{"state":"PENDING"}})
            ),
            entry(
                2,
                7,
                json!({"mergeable":"CONFLICTING","reviewDecision":"CHANGES_REQUESTED",
                "statusCheckRollup":{"state":"FAILURE"}})
            ),
            // Neither a repeated one nor one the account may not see stops the others.
            entry(4, 9, json!({})),
            null,
            {"position":5,"pullRequest":null},
        ]);
        let answer = reply("Owner/Repo", json!({"number":3,"entries":{"nodes":nodes}}));
        let revision = header(Value::Null).revision;
        let (members, requests) = serve(vec![answer], |origin| {
            revision.stack_at(&format!("{origin}/repos/owner/repo"), Some("test"), 3)
        });
        let members = members.unwrap();
        let shown: Vec<_> = members
            .iter()
            .map(|m| (m.number, m.standing, m.checks, m.conflicting, m.review))
            .collect();
        assert_eq!(
            shown,
            [
                (9, Standing::Draft, Some(Outcome::Pending), false, None),
                (
                    7,
                    Standing::Open,
                    Some(Outcome::Failing),
                    true,
                    Some(Decision::ChangesRequested)
                ),
                (5, Standing::Merged, Some(Outcome::None), false, None),
            ]
        );
        assert_eq!(members[2].title, "Part 1");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/graphql");
        assert_eq!(
            requests[0].payload["variables"],
            json!({"owner":"owner","repo":"repo","number":7})
        );
    }

    #[test]
    fn another_stack_or_repository_is_refused() {
        let nodes = json!({"nodes":[entry(1, 7, json!({}))]});
        for (name, stack) in [
            ("owner/repo", json!({"number":4,"entries":nodes})),
            ("owner/repo", Value::Null),
            ("other/repo", json!({"number":3,"entries":nodes})),
            ("owner/repo", json!({"number":3})),
        ] {
            let revision = header(Value::Null).revision;
            let (members, _) = serve(vec![reply(name, stack)], |origin| {
                revision.stack_at(&format!("{origin}/repos/owner/repo"), Some("test"), 3)
            });
            assert!(members.is_err());
        }
    }
}
