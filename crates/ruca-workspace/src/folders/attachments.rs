//! Folder work-item metadata. Resolving identities here never contacts a provider.
use super::task::LinkedTask;
use crate::{invalid, references::Reference};
use serde::{Deserialize, Serialize};
use std::io;

const MAX_ITEMS: usize = 128;
const MAX_BYTES: usize = 128 * 1024;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Attachment {
    provider: String,
    #[serde(rename = "type")]
    kind: String,
    number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linear_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jira_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linear_workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linear_organization_url_key: Option<String>,
}

impl Attachment {
    fn check(&mut self) -> io::Result<()> {
        let invalid_item = || invalid("Invalid folder workspace attachment");
        for field in [
            &mut self.identifier,
            &mut self.title,
            &mut self.url,
            &mut self.repo_id,
            &mut self.linear_identifier,
            &mut self.jira_identifier,
            &mut self.linear_workspace_id,
            &mut self.linear_organization_url_key,
        ] {
            if field
                .as_ref()
                .is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control))
            {
                return Err(invalid_item());
            }
            *field = field
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        let keyed = matches!(self.provider.as_str(), "linear" | "jira");
        self.identifier = self
            .identifier
            .take()
            .or_else(|| self.linear_identifier.clone())
            .or_else(|| self.jira_identifier.clone());
        if !matches!(
            self.provider.as_str(),
            "github" | "gitlab" | "linear" | "jira" | "gitea" | "bitbucket" | "azure-devops"
        ) || !matches!(self.kind.as_str(), "issue" | "pr" | "mr")
            || (self.kind == "mr" && self.provider != "gitlab")
            || (keyed && self.kind != "issue")
            || self.number > 9_007_199_254_740_991
            || (self.number == 0 && !(keyed && self.identifier.is_some()))
        {
            return Err(invalid_item());
        }
        if let Some(s) = &self.url {
            let url = reqwest::Url::parse(s).map_err(|_| invalid_item())?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.has_host()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(invalid_item());
            }
            if let Ok(r) = Reference::parse(s)
                && (r.provider != self.provider
                    || r.kind != self.kind
                    || if let Some(id) = r.identifier {
                        self.identifier
                            .as_ref()
                            .is_some_and(|s| !s.eq_ignore_ascii_case(&id))
                    } else {
                        r.number != self.number
                    })
            {
                return Err(invalid(
                    "Attachment fields do not match the issue or review URL",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn reference(&self) -> Option<Reference> {
        Reference::parse(self.url.as_ref()?)
            .ok()
            .filter(|r| r.provider == self.provider && r.kind == self.kind)
    }

    pub(super) fn linear_workspace(
        &self,
        key: &str,
        organization: &str,
    ) -> Result<Option<uuid::Uuid>, ()> {
        let Some(reference) = self.reference().filter(|r| r.key == key) else {
            return Ok(None);
        };
        let identifier = reference.identifier.as_deref().ok_or(())?;
        if self
            .linear_organization_url_key
            .as_deref()
            .is_some_and(|org| !org.eq_ignore_ascii_case(organization))
            || [&self.identifier, &self.linear_identifier]
                .into_iter()
                .flatten()
                .any(|s| !s.eq_ignore_ascii_case(identifier))
        {
            return Err(());
        }
        self.linear_workspace_id
            .as_deref()
            .map(|value| {
                uuid::Uuid::parse_str(value)
                    .ok()
                    .filter(|id| !id.is_nil())
                    .ok_or(())
            })
            .transpose()
    }

    fn key(&self) -> Key {
        let reference = self.reference();
        let proven = reference.is_some();
        let scope = self.url.as_deref().map(|s| {
            reference.map(|r| r.key).unwrap_or_else(|| {
                let Ok(mut url) = reqwest::Url::parse(s) else {
                    return s.to_owned();
                };
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
        });
        Key {
            provider: self.provider.clone(),
            kind: self.kind.clone(),
            item: if matches!(self.provider.as_str(), "linear" | "jira") {
                self.identifier
                    .clone()
                    .unwrap_or_else(|| self.number.to_string())
            } else {
                self.number.to_string()
            },
            url: scope,
            proven,
            repo: self.repo_id.clone(),
            workspace: self.linear_workspace_id.clone(),
            organization: self.linear_organization_url_key.clone(),
        }
    }

    fn primary(&self) -> Option<Box<LinkedTask>> {
        let mut task = LinkedTask {
            provider: self.provider.clone(),
            kind: self.kind.clone(),
            number: self.number.into(),
            url: self.url.clone()?,
            title: self.title.clone()?,
            repo_id: self.repo_id.clone(),
            linear_identifier: self.linear_identifier.clone().or_else(|| {
                (self.provider == "linear")
                    .then(|| self.identifier.clone())
                    .flatten()
            }),
            jira_identifier: self.jira_identifier.clone().or_else(|| {
                (self.provider == "jira")
                    .then(|| self.identifier.clone())
                    .flatten()
            }),
        };
        task.normalize().ok()?;
        Some(Box::new(task))
    }

    fn from_task(task: &LinkedTask) -> Option<Self> {
        let mut result = Self {
            provider: task.provider.clone(),
            kind: task.kind.clone(),
            number: task.number.as_u64()?,
            title: Some(task.title.clone()),
            url: Some(task.url.clone()),
            repo_id: task.repo_id.clone(),
            identifier: None,
            linear_identifier: task.linear_identifier.clone(),
            jira_identifier: task.jira_identifier.clone(),
            linear_workspace_id: None,
            linear_organization_url_key: None,
        };
        result.check().ok()?;
        Some(result)
    }

    // Only fields explicitly changed since the caller's snapshot replace concurrent edits.
    fn patch(&mut self, old: Option<&Self>, draft: &Self) {
        for (current, old, new) in [
            (&mut self.title, old.map(|b| &b.title), &draft.title),
            (&mut self.url, old.map(|b| &b.url), &draft.url),
            (&mut self.repo_id, old.map(|b| &b.repo_id), &draft.repo_id),
            (
                &mut self.identifier,
                old.map(|b| &b.identifier),
                &draft.identifier,
            ),
            (
                &mut self.linear_identifier,
                old.map(|b| &b.linear_identifier),
                &draft.linear_identifier,
            ),
            (
                &mut self.jira_identifier,
                old.map(|b| &b.jira_identifier),
                &draft.jira_identifier,
            ),
            (
                &mut self.linear_workspace_id,
                old.map(|b| &b.linear_workspace_id),
                &draft.linear_workspace_id,
            ),
            (
                &mut self.linear_organization_url_key,
                old.map(|b| &b.linear_organization_url_key),
                &draft.linear_organization_url_key,
            ),
        ] {
            if old.map_or(new.is_some(), |before| before != new) {
                *current = new.clone();
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct Key {
    provider: String,
    kind: String,
    item: String,
    url: Option<String>,
    proven: bool,
    repo: Option<String>,
    workspace: Option<String>,
    organization: Option<String>,
}
impl Key {
    fn same(&self, other: &Self) -> bool {
        self == other
            || (self.proven
                && other.proven
                && self.url == other.url
                && self.workspace == other.workspace
                && self.organization == other.organization)
    }
    fn includes(&self, hint: &Self) -> bool {
        self.same(hint)
            || (self.provider == hint.provider
                && self.kind == hint.kind
                && self.item == hint.item
                && [
                    (&self.url, &hint.url),
                    (&self.repo, &hint.repo),
                    (&self.workspace, &hint.workspace),
                    (&self.organization, &hint.organization),
                ]
                .into_iter()
                .all(|(actual, requested)| requested.is_none() || actual == requested))
    }
}

fn bounds(items: &[Attachment]) -> io::Result<()> {
    if items.len() > MAX_ITEMS || serde_json::to_vec(items)?.len() > MAX_BYTES {
        Err(invalid(
            "Folder attachments exceed the 128-item or 128 KiB limit",
        ))
    } else {
        Ok(())
    }
}

fn normalize(mut items: Vec<Attachment>) -> io::Result<Vec<Attachment>> {
    bounds(&items)?;
    let mut rows: Vec<(Key, Attachment)> = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        item.check()?;
        let key = item.key();
        if let Some((saved_key, existing)) = rows.iter_mut().find(|(k, _)| k.same(&key)) {
            let repository = match (&existing.repo_id, &item.repo_id) {
                (Some(a), Some(b)) => Some(a.min(b).clone()),
                _ => None,
            };
            existing.patch(None, &item);
            if let Some(repository) = repository {
                existing.repo_id = Some(repository);
            }
            *saved_key = existing.key();
        } else {
            rows.push((key, item));
        }
    }
    // A sparse record can describe several repositories. Absorb it only when exactly one richer record qualifies.
    let mut i = 0;
    while i < rows.len() {
        let mut targets = rows
            .iter()
            .enumerate()
            .filter(|(j, (k, _))| i != *j && k.includes(&rows[i].0))
            .map(|(j, _)| j);
        if let (Some(target), None) = (targets.next(), targets.next()) {
            let mut rich = rows[i].1.clone();
            rich.patch(None, &rows[target].1);
            rows[target].1 = rich;
            rows.remove(i);
        } else {
            i += 1;
        }
    }
    let normalized: Vec<_> = rows.into_iter().map(|(_, item)| item).collect();
    bounds(&normalized)?;
    Ok(normalized)
}

fn find_unique(keys: &[Key], wanted: &Key, compatible: impl Fn(&Key) -> bool) -> Option<usize> {
    if let Some(index) = keys.iter().position(|k| k.same(wanted)) {
        return Some(index);
    }
    let mut hits = keys.iter().enumerate().filter(|(_, k)| compatible(k));
    let (i, _) = hits.next()?;
    hits.next().is_none().then_some(i)
}

fn merge(
    base: &[Attachment],
    mut current: Vec<Attachment>,
    draft: &[Attachment],
) -> io::Result<Vec<Attachment>> {
    let current_keys: Vec<_> = current.iter().map(Attachment::key).collect();
    let base_keys: Vec<_> = base.iter().map(Attachment::key).collect();
    let draft_keys: Vec<_> = draft.iter().map(Attachment::key).collect();
    let mut removed = vec![false; current.len()];
    let mut seen = vec![false; draft.len()];
    for (i, b) in base_keys.iter().enumerate() {
        let d = find_unique(&draft_keys, b, |k| k.includes(b));
        let c = find_unique(&current_keys, b, |k| k.includes(b));
        if let Some(d) = d {
            seen[d] = true;
        }
        if let Some(c) = c {
            if let Some(d) = d {
                // A formerly unscoped record may have been claimed by different repositories.
                if current_keys[c].includes(&draft_keys[d])
                    || draft_keys[d].includes(&current_keys[c])
                {
                    current[c].patch(Some(&base[i]), &draft[d]);
                } else {
                    seen[d] = false;
                }
            } else {
                removed[c] = true;
            }
        }
    }
    let mut merged: Vec<_> = current
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !removed[*i])
        .map(|(_, item)| item)
        .collect();
    for (i, item) in draft.iter().enumerate() {
        if !seen[i] && !current_keys.iter().any(|k| k.same(&draft_keys[i])) {
            merged.push(item.clone());
        }
    }
    normalize(merged)
}

impl super::Fields {
    /// Links items, each with its title, and removes links by their keys. The primary item stays
    /// while it is linked. Without one, the first linked item that can be shown becomes it.
    pub(crate) fn edit_links(
        &mut self,
        add: &[(Reference, String)],
        remove: &[String],
    ) -> io::Result<()> {
        let gone = |link: Option<Reference>| link.is_some_and(|r| remove.contains(&r.key));
        let mut items = self.linked_items.clone().unwrap_or_default();
        items.retain(|item| !gone(item.reference()));
        for (link, title) in add {
            if items
                .iter()
                .any(|item| item.reference().is_some_and(|r| r.key == link.key))
            {
                continue;
            }
            // Written by whoever opened the issue.
            let title = title.chars().filter(|c| !c.is_control()).take(500);
            items.push(Attachment {
                provider: link.provider.clone(),
                kind: link.kind.clone(),
                number: link.number,
                identifier: link.identifier.clone(),
                title: Some(title.collect()),
                url: Some(link.url.clone()),
                repo_id: None,
                linear_identifier: None,
                jira_identifier: None,
                linear_workspace_id: None,
                linear_organization_url_key: None,
            });
        }
        // One that this version does not know stays as it is.
        let (items, unknown): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|item| item.clone().check().is_ok());
        let mut items = normalize(items)?;
        items.extend(unknown);
        bounds(&items)?;
        if gone(self.linked_task.as_ref().and_then(|t| t.reference())) {
            self.linked_task = None;
        }
        if self.linked_task.is_none() {
            self.linked_task = items.iter().find_map(Attachment::primary);
        }
        self.linked_items = Some(items);
        Ok(())
    }

    pub(super) fn apply_attachments(
        &mut self,
        selected: Option<Option<Box<LinkedTask>>>,
        requested: Option<Vec<Attachment>>,
        base: Option<Vec<Attachment>>,
    ) -> io::Result<()> {
        let base = base.map(normalize).transpose()?;
        if requested.is_none() && selected.is_none() {
            return Ok(());
        }
        let previous = self.linked_task.as_deref().and_then(Attachment::from_task);
        let mut current = self.linked_items.clone().unwrap_or_default();
        if let Some(item) = previous.as_ref() {
            let key = item.key();
            if !current.iter().any(|v| v.key().includes(&key)) {
                current.push(item.clone());
            }
        }
        if let Some(requested) = requested {
            let draft = normalize(requested)?;
            let items = if let Some(base) = base {
                merge(&base, current, &draft)?
            } else {
                draft
            };
            let selected = selected
                .as_ref()
                .map(|s| s.as_deref())
                .unwrap_or(self.linked_task.as_deref())
                .and_then(Attachment::from_task);
            let previous = selected.as_ref().map(Attachment::key);
            self.linked_task = previous
                .and_then(|k| {
                    let keys: Vec<_> = items.iter().map(Attachment::key).collect();
                    find_unique(&keys, &k, |candidate| candidate.includes(&k)).map(|i| &items[i])
                })
                .or_else(|| {
                    items
                        .iter()
                        .filter(|v| v.kind == "issue")
                        .find(|item| item.primary().is_some())
                })
                .and_then(Attachment::primary);
            self.linked_items = Some(items);
        } else if let Some(selected) = selected {
            if let Some(task) = selected.as_deref().and_then(Attachment::from_task) {
                let key = task.key();
                let keys: Vec<_> = current.iter().map(Attachment::key).collect();
                if let Some(i) = find_unique(&keys, &key, |candidate| candidate.includes(&key)) {
                    current[i].patch(None, &task);
                } else {
                    current.push(task);
                }
            } else if selected.is_none()
                && let Some(previous) = previous
            {
                let key = previous.key();
                let keys: Vec<_> = current.iter().map(Attachment::key).collect();
                if let Some(i) = find_unique(&keys, &key, |candidate| candidate.includes(&key)) {
                    current.remove(i);
                }
            }
            self.linked_items = Some(normalize(current)?);
            self.linked_task = selected;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn list(value: Value) -> Vec<Attachment> {
        normalize(serde_json::from_value(value).unwrap()).unwrap()
    }
    fn issue(scope: &str, title: &str) -> Value {
        json!({"provider":"github","type":"issue","number":1,"url":format!("https://github.com/{scope}/repo/issues/1"),"title":title})
    }

    #[test]
    fn links_edited_by_hand_keep_the_primary_item_and_what_this_version_does_not_know() {
        let link = |n: u64| {
            let url = format!("https://github.com/team/app/issues/{n}");
            (Reference::parse(&url).unwrap(), format!("Task\n{n}"))
        };
        let mut fields = crate::folders::Fields::default();
        fields.edit_links(&[link(1), link(2)], &[]).unwrap();
        fields.edit_links(&[link(2)], &[]).unwrap();
        let primary = |f: &crate::folders::Fields| f.linked_task.as_ref().map(|t| t.title.clone());
        let selected = |f: &crate::folders::Fields| f.references().filter(|r| r.selected).count();
        assert_eq!(fields.linked_items.as_ref().unwrap().len(), 2);
        assert_eq!(primary(&fields).as_deref(), Some("Task1"));
        assert_eq!(selected(&fields), 1);
        fields.edit_links(&[], &[link(1).0.key]).unwrap();
        assert_eq!(primary(&fields).as_deref(), Some("Task2"));
        fields.edit_links(&[], &[link(2).0.key]).unwrap();
        assert!(fields.linked_task.is_none() && fields.references().next().is_none());

        let later = json!({"linkedTask":{"provider":"later","type":"issue","number":3,"title":"New",
            "url":"https://later.example/3"},"linkedItems":[{"provider":"github","type":"issue","number":9},
            {"provider":"later","type":"issue","number":4}]});
        let mut fields: crate::folders::Fields = serde_json::from_value(later.clone()).unwrap();
        fields.edit_links(&[link(1)], &[]).unwrap();
        fields.edit_links(&[], &[link(1).0.key]).unwrap();
        assert_eq!(serde_json::to_value(fields).unwrap(), later);
    }

    #[test]
    fn folder_attachment_ambiguity_does_not_remove_other_scopes() {
        let sparse = json!({"provider":"github","type":"issue","number":1});
        let first = issue("first", "Work");
        let second = issue("second", "Other");
        let base = list(json!([sparse]));
        let mut alias_a = first.clone();
        alias_a["repoId"] = json!("aaa");
        let mut alias_z = first.clone();
        alias_z["repoId"] = json!("zzz");
        let matching_sparse = json!({"provider":"github","type":"issue","number":1,"repoId":"aaa"});
        assert_eq!(
            serde_json::to_value(list(json!([alias_z, alias_a, matching_sparse]))).unwrap(),
            json!([alias_a])
        );
        let current = list(json!([first, second]));
        assert_eq!(
            serde_json::to_value(merge(&base, current, &[]).unwrap()).unwrap(),
            json!([first, second])
        );
        let own = list(json!([first]));
        assert!(merge(&base, own, &[]).unwrap().is_empty());
        let divergent = merge(&base, list(json!([first])), &list(json!([second]))).unwrap();
        assert_eq!(
            serde_json::to_value(divergent).unwrap(),
            json!([first, second])
        );
    }

    #[test]
    fn folder_attachment_rebases_different_fields_and_never_resurrects_concurrent_deletions() {
        let first = issue("first", "Work");
        let mut current = first.clone();
        current["title"] = json!("Concurrent edit");
        let mut draft = first.clone();
        draft["repoId"] = json!("registered-repo");
        draft["url"] = json!("https://github.com/first/repo/issues/1#comment");
        let mut expected = draft.clone();
        expected["title"] = current["title"].clone();
        let base = list(json!([first]));
        let draft = list(json!([draft]));
        assert_eq!(
            serde_json::to_value(merge(&base, list(json!([current])), &draft).unwrap()).unwrap(),
            json!([expected])
        );
        assert!(merge(&base, vec![], &draft).unwrap().is_empty());
    }

    #[test]
    fn folder_attachment_input_limit_applies_after_combining_valid_lists() {
        let rhs = |start: u64, len: u64| {
            list(json!(
                (start..start + len)
                    .map(|n| json!({"provider":"gitlab","type":"mr","number":n}))
                    .collect::<Vec<_>>()
            ))
        };
        assert!(merge(&[], rhs(1, 100), &rhs(101, 29)).is_err());
        let oversized = (1..=60)
            .map(
                |n| json!({"provider":"github","type":"issue","number":n,"title":"x".repeat(3000)}),
            )
            .collect::<Vec<_>>();
        assert!(normalize(serde_json::from_value(json!(oversized)).unwrap()).is_err());
        let expanded=(1..=40).map(|n|json!({"provider":"linear","type":"issue","number":0,"linearIdentifier":format!("{n}-{}","x".repeat(1800))})).collect::<Vec<_>>();
        assert!(serde_json::to_vec(&expanded).unwrap().len() < MAX_BYTES);
        assert!(normalize(serde_json::from_value(json!(expanded)).unwrap()).is_err());
    }
}
