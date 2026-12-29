use crate::{
    Project, ProjectKind, Store, Workspace, github, invalid, lineage::Checkout, project_index,
    workspace_meta::PullLink, workspaces,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, io, path::Path};
use uuid::Uuid;

mod details;
pub use details::LinkEdits;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub kind: String,
    pub tab_id: String,
    pub agent: String,
    pub session_id: Uuid,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub provider: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub url: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<Origin>,
}
/// The selected local link, without conversation origins or account credentials.
#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CurrentLinearIssue {
    pub identifier: String,
    pub organization_url_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
}

fn issue_key(s: &str) -> Option<String> {
    let (prefix, num) = s.split_once('-')?;
    (prefix.bytes().next()?.is_ascii_alphabetic()
        && prefix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !num.is_empty()
        && num.bytes().all(|c| c.is_ascii_digit())
        && num.parse::<u64>().ok()? > 0)
        .then(|| s.to_ascii_uppercase())
}

impl Reference {
    pub fn parse(input: &str) -> io::Result<Self> {
        let err =
            || invalid("Expected a supported issue, pull or merge request URL without credentials");
        if input.len() > 4096 || input.chars().any(char::is_control) {
            return Err(err());
        }
        let mut u = Url::parse(input.trim()).map_err(|_| err())?;
        if !matches!(u.scheme(), "http" | "https")
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err(err());
        }
        u.set_query(None);
        u.set_fragment(None);
        let mut host = u.host_str().ok_or_else(err)?.to_owned();
        if let Some(bare) = host.strip_prefix("www.").filter(|h| {
            matches!(
                *h,
                "github.com"
                    | "gitlab.com"
                    | "codeberg.org"
                    | "bitbucket.org"
                    | "linear.app"
                    | "dev.azure.com"
            )
        }) {
            let bare = bare.to_owned();
            u.set_host(Some(&bare)).map_err(|_| err())?;
            host = bare;
        }
        let parts: Vec<_> = u.path().trim_matches('/').split('/').collect();
        let mut ident = None;
        let (provider, kind, path, number) = if host == "linear.app" {
            if parts.len() < 3 || parts[1] != "issue" {
                return Err(err());
            }
            let key = issue_key(parts[2]).ok_or_else(err)?;
            let path = format!("/{}/issue/{key}", parts[0].to_ascii_lowercase());
            ident = Some(key);
            ("linear", "issue", path, 0)
        } else if let Some(i) = parts.iter().position(|&p| p == "browse").filter(|&i| {
            i + 2 == parts.len()
                && !parts[..i].contains(&"repos")
                && !matches!(
                    host.as_str(),
                    "github.com"
                        | "gitlab.com"
                        | "codeberg.org"
                        | "bitbucket.org"
                        | "dev.azure.com"
                )
        }) {
            let key = issue_key(parts[i + 1]).ok_or_else(err)?;
            let path = format!("/{}/{key}", parts[..=i].join("/"));
            ident = Some(key);
            ("jira", "issue", path, 0)
        } else {
            let (i, provider, kind) = if let Some(i) =
                parts.iter().position(|&x| x == "-").filter(|&i| {
                    i >= 2
                        && i + 2 < parts.len()
                        && !matches!(
                            host.as_str(),
                            "github.com" | "codeberg.org" | "bitbucket.org" | "dev.azure.com"
                        )
                }) {
                (
                    i + 1,
                    "gitlab",
                    match parts[i + 1] {
                        "issues" => "issue",
                        "merge_requests" => "mr",
                        _ => return Err(err()),
                    },
                )
            } else if let Some(i) = parts
                .iter()
                .position(|&x| x == "pullrequest")
                .filter(|&i| i >= 2 && parts[i - 2] == "_git" && host == "dev.azure.com")
            {
                (i, "azure-devops", "pr")
            } else if parts.len() >= 4 {
                match (host.as_str(), parts[2]) {
                    ("github.com", "pull") => (2, "github", "pr"),
                    ("github.com", "issues") => (2, "github", "issue"),
                    ("codeberg.org", "pulls") => (2, "gitea", "pr"),
                    ("codeberg.org", "issues") => (2, "gitea", "issue"),
                    ("bitbucket.org", "pull-requests") => (2, "bitbucket", "pr"),
                    ("bitbucket.org", "issues") => (2, "bitbucket", "issue"),
                    _ => return Err(err()),
                }
            } else {
                return Err(err());
            };
            let num = parts
                .get(i + 1)
                .and_then(|n| n.parse::<u64>().ok())
                .filter(|&n| (1..=9_007_199_254_740_991).contains(&n))
                .ok_or_else(err)?;
            (
                provider,
                kind,
                format!("/{}/{num}", parts[..=i].join("/")),
                num,
            )
        };
        u.set_path(&path);
        let identity_path = if matches!(provider, "github" | "gitlab" | "gitea") {
            path.to_ascii_lowercase()
        } else {
            path
        };
        let origin = match u.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        };
        let key = serde_json::to_string(&(provider, kind, origin, identity_path))?;
        Ok(Self {
            provider: provider.into(),
            kind: kind.into(),
            number,
            identifier: ident,
            url: u.to_string(),
            key,
            selected: false,
            origins: Vec::new(),
        })
    }
}

#[derive(Serialize)]
pub struct Hit {
    pub repo: Project,
    pub workspace: Workspace,
    pub archived: bool,
    pub reference: Reference,
}

impl crate::Catalog {
    fn reference_checkout(&self, repo: &Path, workspace: &Path) -> Option<&Checkout> {
        self.worktree_lineage
            .get(repo)?
            .reference_checkouts
            .get(workspace)
    }

    /// Existing profiles can have unbound references. Bind on the next
    /// write, and never merge a replacement checkout with its predecessor.
    fn bind_references(
        &mut self,
        project: &Project,
        workspace: &Path,
        expected: Option<&Checkout>,
    ) -> io::Result<()> {
        if project.kind == ProjectKind::Folder && expected.is_none() {
            return Ok(());
        }
        let checkout = Checkout::for_references(&project.path, workspace)?;
        if expected.is_some_and(|old| old != &checkout) {
            return Err(invalid(
                "The checkout changed before the task could be linked.",
            ));
        }
        if let Some(old) = self.reference_checkout(&project.path, workspace) {
            if old == &checkout {
                return Ok(());
            }
            if let Some(rows) = self.references.get_mut(&project.path) {
                rows.remove(workspace);
            }
        }
        self.worktree_lineage
            .entry(project.path.clone())
            .or_default()
            .reference_checkouts
            .insert(workspace.to_owned(), checkout);
        Ok(())
    }

    pub(crate) fn workspace_references(
        &self,
        repo: &Path,
        workspace: &Path,
    ) -> Cow<'_, [Reference]> {
        let checkout = self
            .reference_checkout(repo, workspace)
            .and_then(|_| Checkout::for_references(repo, workspace).ok());
        self.references_at(repo, workspace, checkout.as_ref())
    }

    pub(crate) fn references_at(
        &self,
        repo: &Path,
        workspace: &Path,
        checkout: Option<&Checkout>,
    ) -> Cow<'_, [Reference]> {
        if self
            .reference_checkout(repo, workspace)
            .is_some_and(|saved| Some(saved) != checkout)
        {
            return Cow::Borrowed(&[]);
        }
        let rows = self.references.get(repo).and_then(|all| all.get(workspace));
        let mut view = Cow::Borrowed(rows.map(Vec::as_slice).unwrap_or_default());
        for task in self
            .metadata
            .get(repo)
            .and_then(|m| m.get(workspace))
            .into_iter()
            .flat_map(|m| m.folder.references())
        {
            let items = view.to_mut();
            if let Some(existing) = items.iter_mut().find(|r| r.key == task.key) {
                existing.selected |= task.selected;
            } else {
                items.push(task);
            }
        }
        view
    }
}

#[derive(Clone, Copy)]
pub enum Edit {
    Attach,
    Remove,
    Select,
    Deselect,
}

/// Applies `edit` for one item to the links of a workspace.
fn change_row(rows: &mut Vec<Reference>, mut item: Reference, edit: Edit) -> io::Result<()> {
    match (edit, rows.iter().position(|r| r.key == item.key)) {
        (Edit::Remove, Some(i)) => {
            rows.remove(i);
        }
        (Edit::Select, Some(i)) if !rows[i].selected => {
            let mut row = rows.remove(i);
            row.selected = true;
            // Behind the selected ones of its kind: the first of them stays the current item.
            let last = rows
                .iter()
                .rposition(|r| r.selected && (&r.provider, &r.kind) == (&row.provider, &row.kind));
            rows.insert(last.map_or(i, |last| i.max(last + 1)), row);
        }
        (Edit::Deselect, Some(i)) => rows[i].selected = false,
        (Edit::Attach | Edit::Select, None) => {
            if rows.len() >= 256 {
                return Err(invalid("A workspace can store up to 256 references"));
            }
            item.selected = matches!(edit, Edit::Select);
            rows.push(item);
        }
        _ => {}
    }
    Ok(())
}

impl Store {
    /// Record only recognized links from a completed local conversation in its exact registered checkout.
    pub fn observe_chat_references(
        &self,
        cwd: &Path,
        session: Uuid,
        agent: &str,
        observed: &[Reference],
    ) -> io::Result<()> {
        let path = crate::canonical_path(cwd)?;
        if !matches!(agent, "codex" | "claude" | "opencode" | "gemini") || observed.len() > 256 {
            return Err(invalid("Unsupported agent or too many references"));
        }
        let origin = Origin {
            kind: "observed".into(),
            tab_id: format!("structured-agent-session-{session}"),
            agent: agent.into(),
            session_id: session,
        };
        // Not under the lock, which others wait for.
        let (mut owners, mut silent) = (self.list()?, None);
        owners.retain(|p| {
            let rows = crate::reach::known(workspaces(p), &mut silent);
            rows.is_some_and(|rows| rows.iter().any(|w| w.path == path))
        });
        if owners.is_empty() {
            let gone = || invalid("The chat directory must be a registered workspace root");
            return Err(silent.unwrap_or_else(gone));
        }
        self.change_catalog(|c| {
            let owner = &owners[0];
            if owners.len() > 1
                || !c.projects.contains(owner)
                || c.archived
                    .get(&owner.path)
                    .is_some_and(|set| set.contains(&path))
            {
                return Err(invalid("Choose a uniquely registered active workspace"));
            }
            c.bind_references(owner, &path, None)?;
            let items = c
                .references
                .entry(owner.path.clone())
                .or_default()
                .entry(path.clone())
                .or_default();
            for input in observed {
                let item = Reference::parse(&input.url)?;
                let row = match items.iter().position(|r| r.key == item.key) {
                    Some(index) => &mut items[index],
                    None if items.len() < 256 => {
                        items.push(item);
                        items.last_mut().unwrap()
                    }
                    None => return Err(invalid("A workspace can store up to 256 references")),
                };
                if !row.origins.contains(&origin) {
                    if row.origins.len() >= 128 {
                        return Err(invalid("A reference can store up to 128 origins"));
                    }
                    row.origins.push(origin.clone());
                }
            }
            Ok(())
        })
    }
    pub fn edit_reference(
        &self,
        project: &Project,
        ws: &Workspace,
        input: &str,
        add: bool,
    ) -> io::Result<Vec<Reference>> {
        self.update_reference(
            project,
            ws,
            input,
            if add { Edit::Attach } else { Edit::Remove },
        )
    }

    pub fn update_reference(
        &self,
        project: &Project,
        ws: &Workspace,
        input: &str,
        edit: Edit,
    ) -> io::Result<Vec<Reference>> {
        self.update_reference_at(project, ws, input, edit, None, None)
    }

    /// Select a task only on the checkout returned by this creation request. With `adopt_pull`,
    /// for a branch without a pull request, one of origin or upstream becomes the one whose checks
    /// the workspace shows.
    pub fn link_created_task(
        &self,
        project: &Project,
        ws: &Workspace,
        input: &str,
        checkout: &Checkout,
        adopt_pull: bool,
    ) -> io::Result<()> {
        // Git is asked before the catalog is locked.
        let pull = PullLink::of(&Reference::parse(input)?)
            .filter(|pull| adopt_pull && github::remote_of(&project.path, &pull.repo).is_some());
        self.update_reference_at(project, ws, input, Edit::Select, Some(checkout), pull)
            .map(drop)
    }

    fn update_reference_at(
        &self,
        project: &Project,
        ws: &Workspace,
        input: &str,
        edit: Edit,
        expected: Option<&Checkout>,
        pull: Option<PullLink>,
    ) -> io::Result<Vec<Reference>> {
        let item = Reference::parse(input)?;
        self.change_catalog(|c| {
            let p = c.projects[project_index(&c.projects, &project.path)?].clone();
            if !workspaces(&p)?
                .iter()
                .any(|w| w.path == ws.path && (expected.is_none() || w == ws))
            {
                return Err(invalid("Unknown workspace for this project"));
            }
            c.bind_references(&p, &ws.path, expected)?;
            let rows = c
                .references
                .entry(p.path.clone())
                .or_default()
                .entry(ws.path.clone())
                .or_default();
            if matches!(edit, Edit::Select | Edit::Deselect) && p.kind != crate::ProjectKind::Git {
                return Err(invalid(
                    "Use folder update linkedTask to change a folder's primary item",
                ));
            }
            change_row(rows, item, edit)?;
            if let Some(pull) = pull {
                let rows = c.metadata.entry(p.path.clone()).or_default();
                rows.entry(ws.path.clone()).or_default().adopt_pull(pull);
            }
            Ok(c.workspace_references(&p.path, &ws.path).into_owned())
        })
    }
    pub fn references(&self, repo: &Path, ws: &Path) -> io::Result<Vec<Reference>> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, repo)?];
        Ok(c.workspace_references(&p.path, ws).into_owned())
    }
    /// Resolve the issue selected first and its optional folder attachment from the same catalog snapshot.
    pub fn current_linear_issue(
        &self,
        repo: &Path,
        ws: &Path,
    ) -> io::Result<Option<CurrentLinearIssue>> {
        self.selected_linear_issue(repo, ws, false)
    }

    /// An absent organization hint can be verified by the provider; a conflicting saved hint cannot.
    pub fn current_linear_write_issue(
        &self,
        repo: &Path,
        ws: &Path,
    ) -> io::Result<Option<CurrentLinearIssue>> {
        self.selected_linear_issue(repo, ws, true)
    }

    fn selected_linear_issue(
        &self,
        repo: &Path,
        ws: &Path,
        writing: bool,
    ) -> io::Result<Option<CurrentLinearIssue>> {
        let catalog = self.catalog()?;
        let project = &catalog.projects[project_index(&catalog.projects, repo)?];
        let refs = catalog.workspace_references(&project.path, ws);
        let Some(row) = refs
            .iter()
            .find(|r| r.selected && r.provider == "linear" && r.kind == "issue")
        else {
            return Ok(None);
        };
        let parsed = Reference::parse(&row.url)?;
        if parsed.provider != "linear"
            || parsed.key != row.key
            || parsed.identifier != row.identifier
        {
            return Ok(None);
        }
        let url = Url::parse(&parsed.url).map_err(io::Error::other)?;
        let Some(org) = url
            .path_segments()
            .and_then(|mut s| s.next())
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let Some(identifier) = parsed.identifier else {
            return Ok(None);
        };
        let hint = catalog
            .metadata
            .get(&project.path)
            .and_then(|m| m.get(ws))
            .map(|m| m.folder.linear_workspace(&parsed.key, org))
            .unwrap_or(Ok(None));
        let workspace_id = if writing {
            hint.map_err(|()| io::ErrorKind::PermissionDenied)?
        } else {
            hint.ok().flatten()
        };
        Ok(Some(CurrentLinearIssue {
            identifier,
            organization_url_key: org.to_owned(),
            workspace_id,
        }))
    }

    /// `broken` hears of each project that has references but cannot be searched, without an
    /// error if its folder is missing. An error it returns ends the search.
    pub fn find_references(
        &self,
        query: &str,
        repo: Option<&Path>,
        ws: Option<&Path>,
        archived: bool,
        limit: usize,
        mut broken: impl FnMut(&Project, Option<io::Error>) -> io::Result<()>,
    ) -> io::Result<(Vec<Hit>, bool)> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid("Reference limit must be 1 to 1000"));
        }
        let key = issue_key(query.trim());
        let identity = if key.is_none() {
            Some(Reference::parse(query)?.key)
        } else {
            None
        };
        let c = self.catalog()?;
        let mut hits = Vec::new();
        let mut count = 0;
        let mut bytes = 0;
        for p in &c.projects {
            if repo.is_some_and(|r| r != p.path) {
                continue;
            }
            if !c.references.contains_key(&p.path)
                && c.metadata
                    .get(&p.path)
                    .and_then(|rows| rows.get(&p.path))
                    .and_then(|m| m.folder.references().next())
                    .is_none()
            {
                continue;
            }
            let rows = match crate::reach::there(&p.path) {
                Ok(true) => workspaces(p).map_err(Some),
                Ok(false) => Err(None),
                Err(e) => Err(Some(e)),
            };
            let rows = match rows {
                Ok(rows) => rows,
                Err(e) => {
                    broken(p, e)?;
                    continue;
                }
            };
            for row in rows {
                if ws.is_some_and(|w| w != row.path) {
                    continue;
                }
                let hidden = c
                    .archived
                    .get(&p.path)
                    .is_some_and(|paths| paths.contains(&row.path));
                if hidden && !archived && ws.is_none() {
                    continue;
                }
                let items = c.workspace_references(&p.path, &row.path);
                let found: Vec<_> = items
                    .iter()
                    .filter(|r| {
                        identity.as_ref() == Some(&r.key) || key.is_some() && r.identifier == key
                    })
                    .collect();
                if found.is_empty() {
                    continue;
                }
                if count >= limit {
                    return Ok((hits, true));
                }
                count += 1;
                for reference in found {
                    let hit = Hit {
                        repo: p.clone(),
                        workspace: row.clone(),
                        archived: hidden,
                        reference: reference.clone(),
                    };
                    bytes += serde_json::to_vec(&hit)?.len();
                    if bytes > 1024 * 1024 {
                        return Err(io::Error::new(
                            io::ErrorKind::FileTooLarge,
                            "Reference results exceed 1 MiB. Narrow the scope or reduce the workspace limit.",
                        ));
                    }
                    hits.push(hit);
                }
            }
        }
        Ok((hits, false))
    }
}
