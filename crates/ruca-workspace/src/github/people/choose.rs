//! What can be chosen before anything is changed: the labels and people that a search can name,
//! and the issue that another one repeats.

use super::{Choices, Item, Kind, choices_at};
use crate::github::{
    instance::Selection,
    issues::Remote,
    work_items::tasks::{self, Query},
};
use serde_json::Value;
use std::{io, path::PathBuf, sync::Arc};

/// The labels or people of the repositories behind some checkouts.
#[derive(Default)]
pub struct Names {
    pub choices: Choices,
    /// Where they are from, and by which accounts.
    from: Vec<Selection>,
}

impl Names {
    /// Reads the names, or gives `known` back where the same accounts would read the same
    /// repositories. One that refuses only makes the list incomplete if another one answers.
    pub fn read(
        paths: &[PathBuf],
        remote: Remote,
        kind: Kind,
        known: Option<Arc<Self>>,
    ) -> io::Result<Arc<Self>> {
        let mut failed = None;
        let mut from = vec![];
        for path in paths {
            match remote.selection(path) {
                Ok(at) if from.contains(&at) => {}
                Ok(at) => from.push(at),
                Err(error) => failed = Some(error),
            }
        }
        match known.filter(|known| known.from == from) {
            Some(known) => Ok(known),
            None => Self::read_from(from, kind, failed).map(Arc::new),
        }
    }

    fn read_from(
        from: Vec<Selection>,
        kind: Kind,
        mut failed: Option<io::Error>,
    ) -> io::Result<Self> {
        let mut choices = Choices::default();
        let mut read = false;
        for at in &from {
            match choices_at(&at.target.base, at.token.as_deref(), kind) {
                Ok(found) => {
                    read = true;
                    choices.cut |= found.cut;
                    choices.names.extend(found.names);
                }
                Err(error) => failed = Some(error),
            }
        }
        choices.cut |= failed.is_some();
        if let Some(error) = failed.filter(|_| !read) {
            return Err(error);
        }
        // GitHub compares these names without case.
        choices.names.sort_by_cached_key(|name| name.to_lowercase());
        choices
            .names
            .dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        Ok(Self { choices, from })
    }
}

impl Item {
    /// Issues of the repository of this item that match `text`, open or not, the latest changed
    /// first.
    pub fn issues(&self, path: &std::path::Path, text: &str) -> io::Result<Vec<Value>> {
        let selected = self.selection(path)?;
        if self.remote() == Remote::Project {
            self.check_account(path)?;
        }
        issues_at(&selected.target.base, selected.token.as_deref(), text)
    }
}

fn issues_at(base: &str, token: Option<&str>, text: &str) -> io::Result<Vec<Value>> {
    // One that names a state itself cannot also ask for all.
    let query = Query::parse(tasks::Kind::Issue, &format!("state:all {text}"))
        .or_else(|_| Query::parse(tasks::Kind::Issue, text))?;
    Ok(query.read_at(base, 1, token)?.rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use serde_json::json;

    fn at(origin: &str, slug: &str) -> Selection {
        let base = format!("{origin}/repos/{slug}");
        Selection::public(base, slug.into(), Some("fixture".into()))
    }

    #[test]
    fn names_of_several_repositories_are_one_list_that_says_when_one_is_missing() {
        let labels = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|name| json!({"name":name})).collect();
            (200, json!(names).to_string())
        };
        let read = |steps: Vec<(u16, String)>| {
            serve(steps, |origin| {
                let from = vec![at(origin, "acme/one"), at(origin, "acme/two")];
                Names::read_from(from, Kind::Label, None)
            })
        };
        let (names, requests) = read(vec![labels(&["ui", "Bug"]), labels(&["bug", "docs"])]);
        let names = names.unwrap();
        assert_eq!(names.choices.names, ["Bug", "docs", "ui"]);
        assert!(!names.choices.cut);
        assert_eq!(
            requests[1].target,
            "/repos/acme/two/labels?per_page=100&page=1"
        );

        let refused = || (403, "{}".to_owned());
        let (names, _) = read(vec![refused(), labels(&["docs"])]);
        let names = names.unwrap();
        assert!(names.choices.cut && names.choices.names == ["docs"]);
        let (names, _) = read(vec![refused(), refused()]);
        assert_eq!(names.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn the_original_is_looked_for_among_open_and_closed_issues_of_one_repository() {
        let empty = json!({"items":[],"total_count":0,"incomplete_results":false}).to_string();
        for (text, asked) in [
            ("", "repo:acme/one is:issue"),
            ("crash OR hang", "repo:acme/one is:issue (crash OR hang)"),
            ("is:open crash", "repo:acme/one is:issue is:open crash"),
        ] {
            let (rows, requests) = serve(vec![(200, empty.clone())], |origin| {
                issues_at(&format!("{origin}/repos/acme/one"), None, text)
            });
            assert!(rows.unwrap().is_empty());
            let url = format!("https://api.github.com{}", requests[0].target);
            let url = reqwest::Url::parse(&url).unwrap();
            let query = url.query_pairs().find(|(key, _)| key == "q");
            assert_eq!(query.unwrap().1, asked);
        }
    }
}
