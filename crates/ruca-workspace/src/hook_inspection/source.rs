//! Read one bounded orca.yaml blob from an immutable commit in a registered primary's local ODB.
pub mod checkout;
mod objects;
pub mod refs;

use super::{CONFIG, FILE_LIMIT, at, empty, project as project_yaml};
use crate::{Project, ProjectKind, Store, setup_imports::checkout_root};
use cap_std::fs::Dir;
use git2::{ObjectFormat, ObjectType, Oid, Reference};
use refs::{Refs, subdir};
use serde_json::Value;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

fn unsafe_storage() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "Hook source storage is unreadable, linked, invalid or too large",
    )
}
fn invalid_ref() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "Choose a valid local branch, HEAD or full commit ID",
    )
}
fn missing() -> io::Error {
    io::Error::new(ErrorKind::NotFound, "No such local hook source commit")
}
fn short_name(name: &str) -> io::Result<&str> {
    let short = name.strip_prefix("refs/heads/").unwrap_or(name);
    if short.is_empty()
        || short == "HEAD"
        || short.starts_with('-')
        || short.starts_with("refs/")
        || short.len() > 1000
        || short.split('/').count() > 29
        || short.contains('\0')
        || !Reference::is_valid_name(&format!("refs/heads/{short}"))
    {
        return Err(invalid_ref());
    }
    Ok(short)
}
fn branch(refs: &Refs, name: &str) -> io::Result<Option<Oid>> {
    let mut full = format!("refs/heads/{}", short_name(name)?);
    for depth in 0..10 {
        match refs.read(&full)? {
            None if depth == 0 => return Ok(None),
            None => return Err(missing()),
            Some(value) => match value.strip_prefix("ref: ") {
                Some(target) if target.starts_with("refs/heads/") => {
                    short_name(target)?;
                    full = target.to_owned();
                }
                Some(_) => return Err(invalid_ref()),
                None => return refs.oid(&value).map(Some).ok_or_else(unsafe_storage),
            },
        }
    }
    Err(unsafe_storage())
}
fn head(refs: &Refs, admin: &Dir) -> io::Result<Oid> {
    let head = refs::ref_file(admin, "HEAD", 2048)?.ok_or_else(missing)?;
    if let Some(next) = head.trim_end().strip_prefix("ref: ") {
        if !next.starts_with("refs/heads/") {
            return Err(invalid_ref());
        }
        branch(refs, next)?.ok_or_else(missing)
    } else {
        refs.oid(head.trim_end()).ok_or_else(unsafe_storage)
    }
}
fn base(refs: &Refs, admin: &Dir, name: &str) -> io::Result<Oid> {
    if name == "HEAD" {
        return head(refs, admin);
    }
    if let Some(id) = refs.oid(name) {
        return Ok(id);
    }
    let short = short_name(name)?;
    let found = branch(refs, name)?.ok_or_else(missing)?;
    if short == name
        && (refs.read(&format!("refs/tags/{name}"))?.is_some()
            || refs.read(&format!("refs/remotes/{name}"))?.is_some())
    {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "Ambiguous base; choose refs/heads/BRANCH",
        ));
    }
    Ok(found)
}
fn forbid(dir: &Dir, name: &str) -> io::Result<()> {
    match dir.symlink_metadata(name) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(unsafe_storage()),
    }
}
/// Directory handles captured for the selected primary repository. Paired hosts retain both across requests.
pub struct LocalGit {
    pub admin: Dir,
    pub objects: Dir,
    pub format: ObjectFormat,
}

/// Verify an immutable commit or annotated tag chain using only the pinned local object store.
pub fn branch_target(git: LocalGit, profile: &Path, mut id: Oid) -> io::Result<Oid> {
    let mut objects = objects::Objects::open(git.objects, git.format, profile)?;
    for _ in 0..16 {
        match objects.verified_kind(id, None, 4 * 1024 * 1024)? {
            ObjectType::Commit => {
                objects.repo.find_commit(id).map_err(|_| unsafe_storage())?;
                return Ok(id);
            }
            ObjectType::Tag => {
                id = objects
                    .repo
                    .find_tag(id)
                    .map_err(|_| unsafe_storage())?
                    .target_id()
            }
            _ => return Err(invalid_ref()),
        }
    }
    Err(invalid_ref())
}

/// Read only a conventional regular PR template committed in a pinned, published head.
pub fn review_template(git: LocalGit, profile: &Path, head: Oid) -> io::Result<String> {
    hosted_review_template(git, profile, head, false)
}
pub fn hosted_review_template(
    git: LocalGit,
    profile: &Path,
    head: Oid,
    gitlab: bool,
) -> io::Result<String> {
    let mut objects = objects::Objects::open(git.objects, git.format, profile)?;
    objects.verify(head, ObjectType::Commit, 4 * 1024 * 1024)?;
    let top = objects
        .repo
        .find_commit(head)
        .map_err(|_| unsafe_storage())?
        .tree_id();
    objects.verify(top, ObjectType::Tree, 8 * 1024 * 1024)?;
    let merge_templates = &[
        ".gitlab/merge_request_templates/Default.md",
        ".gitlab/merge_request_templates/default.md",
        ".gitlab/merge_request_template.md",
        ".gitlab/MERGE_REQUEST_TEMPLATE.md",
    ];
    let pull_templates = &[
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".azuredevops/pull_request_template.md",
        ".azuredevops/PULL_REQUEST_TEMPLATE.md",
        ".gitea/pull_request_template.md",
        ".gitea/PULL_REQUEST_TEMPLATE.md",
        "pull_request_template.md",
        "PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        "docs/PULL_REQUEST_TEMPLATE.md",
    ];
    'candidate: for path in merge_templates
        .iter()
        .filter(|_| gitlab)
        .chain(pull_templates)
    {
        let mut parts = path.split('/').peekable();
        let mut dir = top;
        while let Some(name) = parts.next() {
            let tree = objects.repo.find_tree(dir).map_err(|_| unsafe_storage())?;
            let Some(entry) = tree.get_name(name) else {
                continue 'candidate;
            };
            if parts.peek().is_some() {
                if entry.filemode_raw() != 0o040000 {
                    return Err(unsafe_storage());
                }
                dir = entry.id();
                drop(entry);
                drop(tree);
                objects.verify(dir, ObjectType::Tree, 8 * 1024 * 1024)?;
                continue;
            }
            if !matches!(entry.filemode_raw(), 0o100644 | 0o100755) {
                return Err(unsafe_storage());
            }
            let id = entry.id();
            drop(entry);
            drop(tree);
            objects.verify(id, ObjectType::Blob, 64 * 1024)?;
            let blob = objects.repo.find_blob(id).map_err(|_| unsafe_storage())?;
            return std::str::from_utf8(blob.content())
                .ok()
                .filter(|s| !s.contains('\0'))
                .map(str::to_owned)
                .ok_or_else(unsafe_storage);
        }
    }
    Ok(String::new())
}

pub fn inspect(
    store: &Store,
    project: &Project,
    root: &Dir,
    git: LocalGit,
    requested: (Option<&str>, Option<&str>),
    check: bool,
) -> io::Result<Value> {
    let LocalGit {
        admin,
        objects: odb,
        format,
    } = git;
    forbid(&admin, "commondir")?;
    if let Some(info) = subdir(&odb, "info")? {
        forbid(&info, "alternates")?;
        forbid(&info, "http-alternates")?;
    }
    let refs = Refs::open(format, admin.try_clone()?)?;
    let (requested_branch, requested_base) = requested;
    // Validate even an unused fallback, without looking up its object.
    if let Some(b) = requested_base
        && b != "HEAD"
        && refs.oid(b).is_none()
    {
        short_name(b)?;
    }
    let selected = requested_branch
        .map(|b| branch(&refs, b))
        .transpose()?
        .flatten();
    let id = if let Some(id) = selected {
        id
    } else if let Some(b) = requested_base {
        base(&refs, &admin, b)?
    } else if let Some(b) = store.repo_settings(&project.path)?.base_ref {
        base(&refs, &admin, &b)?
    } else if let Some(id) = branch(&refs, "main")? {
        id
    } else if let Some(id) = branch(&refs, "master")? {
        id
    } else {
        head(&refs, &admin)?
    };
    let mut objects = objects::Objects::open(odb, format, store.profile_dir())?;
    objects.verify(id, ObjectType::Commit, 1024 * 1024)?;
    let tree = objects
        .repo
        .find_commit(id)
        .map_err(|_| unsafe_storage())?
        .tree_id();
    objects.verify(tree, ObjectType::Tree, 8 * 1024 * 1024)?;
    let entry = objects
        .repo
        .find_tree(tree)
        .map_err(|_| unsafe_storage())?
        .get_name(CONFIG)
        .map(|e| (e.id(), e.filemode_raw()));
    let mut selected = match entry {
        None => empty(check),
        Some((oid, 0o100644 | 0o100755)) => {
            objects.verify(oid, ObjectType::Blob, FILE_LIMIT)?;
            let blob = objects.repo.find_blob(oid).map_err(|_| unsafe_storage())?;
            project_yaml(
                std::str::from_utf8(blob.content()).map_err(|_| unsafe_storage())?,
                project.kind,
                check,
            )?
        }
        Some(_) => return Err(unsafe_storage()),
    };
    let mut result = if check {
        selected["hasHooks"] = (!selected["hooks"].is_null()).into();
        selected["mayNeedUpdate"] = false.into();
        selected
    } else {
        let mut installed = at(root, project.kind, false)?;
        for key in ["setupConfig", "setupTrust", "archiveTrust"] {
            let fields = installed.as_object_mut().unwrap();
            match selected.get(key) {
                Some(value) => {
                    fields.insert(key.into(), value.clone());
                }
                None => {
                    fields.remove(key);
                }
            }
        }
        installed
    };
    result["resolvedCommit"] = id.to_string().into();
    Ok(result)
}
impl Store {
    pub fn source_hook_inspection(
        &self,
        path: &Path,
        requested: (Option<&str>, Option<&str>),
        check: bool,
    ) -> io::Result<Value> {
        let project = self.get(path)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Choose a registered primary Git checkout",
            ));
        }
        let root = checkout_root(&project.path)?;
        let admin = if project.is_bare() {
            root.try_clone()?
        } else {
            subdir(&root, ".git")?.ok_or_else(unsafe_storage)?
        };
        forbid(&admin, "commondir")?;
        // The live repository supplies only its hash format. Object reads use the pinned handles.
        let repo = git2::Repository::open_ext(
            &project.path,
            git2::RepositoryOpenFlags::NO_SEARCH,
            std::iter::empty::<&Path>(),
        )
        .map_err(|_| unsafe_storage())?;
        let objects = subdir(&admin, "objects")?.ok_or_else(unsafe_storage)?;
        inspect(
            self,
            &project,
            &root,
            LocalGit {
                admin,
                objects,
                format: repo.object_format(),
            },
            requested,
            check,
        )
    }
}
