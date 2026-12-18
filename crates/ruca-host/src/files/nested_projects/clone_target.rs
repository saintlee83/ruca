//! Read-only destination-host preflight. The submitted URL is an identity, never a fetch source.
use super::{Grants, discovery};
use crate::{
    files,
    shares::{DENIED, Fault, INVALID},
};
use cap_std::fs::Dir;
use ruca_workspace::{
    CloneTargetNames, ProjectKind, Store,
    hook_inspection::source::refs::{Refs, ref_file},
};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use url::Url;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    url: String,
    destination: PathBuf,
    folder_name: Option<String>,
}

struct Remote {
    host: String,
    port: Option<u16>,
    path: String,
}
impl Remote {
    fn parse(input: &str) -> Option<Self> {
        if input.len() > 4096
            || input.is_empty()
            || input.chars().any(|c| c.is_whitespace() || c.is_control())
            || input.contains(['\\', '?', '#'])
        {
            return None;
        }
        let url = if input.contains("://") {
            Url::parse(input).ok()?
        } else {
            let (authority, path) = input.split_once(':')?;
            if authority.len() < 2
                || authority.starts_with('-')
                || authority.contains('/')
                || path.starts_with(['/', ':'])
            {
                return None;
            }
            Url::parse(&format!("ssh://{authority}/{path}")).ok()?
        };
        if !matches!(url.scheme(), "https" | "http" | "ssh" | "git")
            || url.password().is_some()
            || (url.scheme() != "ssh" && !url.username().is_empty())
        {
            return None;
        }
        let path = url.path().trim_matches('/');

        if path.is_empty()
            || path
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
        {
            return None;
        }
        let port = url
            .port()
            .filter(|p| !matches!((url.scheme(), p), ("ssh", 22) | ("git", 9418)));
        Some(Self {
            host: url.host_str()?.to_ascii_lowercase(),
            port,
            path: path.to_owned(),
        })
    }
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

// Only the captured single-link config goes to Git's parser. Explicit stdin mode and
// --no-includes prevent reading another config by path. Bound expansion of long subsection names.
fn config_values(config: &str, profile: &Path) -> io::Result<String> {
    let mut input = tempfile::tempfile_in(profile)?;
    input.write_all(config.as_bytes())?;
    input.rewind()?;
    let mut child = Command::new("git")
        .args(["config", "--no-includes", "--file", "-", "--null", "--list"])
        .current_dir(profile)
        .env("GIT_DIR", profile)
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_COUNT")
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    const LIMIT: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() as u64 > LIMIT {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() || bytes.len() as u64 > LIMIT {
        return Err(denied());
    }
    String::from_utf8(bytes).map_err(|_| denied())
}
pub(super) fn valid_https(input: &str) -> bool {
    input.starts_with("https://") && Remote::parse(input).is_some()
}
pub(super) fn saved_matches(
    dir: &Dir,
    private: &[Handle],
    matches_origin: impl FnOnce(&str) -> bool,
    profile: &Path,
) -> io::Result<bool> {
    let marker = discovery::primary_marker(dir, private).map_err(|_| denied())?;
    let admin = discovery::open_dir(dir, ".git").map_err(|_| denied())?;
    if files::dir_id(&admin).map_err(|_| denied())? != marker {
        return Err(denied());
    }
    let (config, id) = discovery::small(&admin, "config", 64 * 1024).map_err(|_| denied())?;
    let values = config_values(&config, profile)?;
    let mut fields = Vec::new();
    for entry in values.split_terminator('\0') {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        if key == "core.worktree"
            || key == "include.path"
            || key.starts_with("includeif.")
            || (key.starts_with("extensions.") && key != "extensions.objectformat")
            || (key == "core.bare"
                && !matches!(
                    value.to_ascii_lowercase().as_str(),
                    "false" | "no" | "off" | "0"
                ))
        {
            return Ok(false);
        }
        fields.push((key, value));
    }
    let one = |key: &str| -> io::Result<Option<&str>> {
        let mut values = fields.iter().filter(|(k, _)| *k == key);
        let value = values.next().map(|(_, v)| *v);
        if values.next().is_some() {
            return Err(denied());
        }
        Ok(value)
    };
    if !one("remote.origin.url")?.is_some_and(matches_origin) {
        return Ok(false);
    }
    let format = match one("extensions.objectformat")? {
        None | Some("sha1") => git2::ObjectFormat::Sha1,
        Some("sha256") => git2::ObjectFormat::Sha256,
        _ => return Ok(false),
    };
    let refs = Refs::open(format, admin.try_clone()?)?;
    if refs.head()?.is_none() {
        let head = ref_file(&admin, "HEAD", 1024)?.ok_or_else(denied)?;
        let Some(branch) = head.trim_end().strip_prefix("ref: refs/heads/") else {
            return Ok(false);
        };
        let full = format!("refs/heads/{branch}");
        if !git2::Reference::is_valid_name(&full)
            || refs.read(&full)?.is_some()
            || one(&format!("branch.{branch}.remote"))? != Some("origin")
            || one(&format!("branch.{branch}.merge"))? != Some(&full)
        {
            return Ok(false);
        }
    }
    let unchanged = discovery::small(&admin, "config", 64 * 1024).map_err(|_| denied())?
        == (config, id)
        && discovery::primary_marker(dir, private).map_err(|_| denied())? == marker;
    Ok(unchanged)
}

impl Grants {
    pub fn check_clone_target(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let req: Request = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if req.destination.as_os_str().len() > 4096
            || !req.destination.is_absolute()
            || req
                .destination
                .components()
                .any(|c| c == Component::ParentDir)
        {
            return Err(INVALID);
        }
        let scope = self.scopes.get(&req.destination).ok_or(DENIED)?;
        let parent = scope.root.checked_root()?;
        let remote = Remote::parse(&req.url).ok_or(INVALID)?;
        let names = CloneTargetNames::new(Path::new(&remote.path), req.folder_name.as_deref())
            .map_err(|_| INVALID)?;
        let public_name = |name: &str| {
            name.len() <= 255 && !name.starts_with('.') && files::valid_edit_name(name)
        };
        if !public_name(names.folder_name()) {
            return Err(INVALID);
        }
        let check = store
            .with_clone_catalog(|projects| {
                names.check(|name| {
                    if !public_name(name) {
                        // This suggested suffix cannot be published. Try the next candidate.
                        return Ok(Some("invalid-name"));
                    }
                    let candidate = scope.path.join(name);
                    let registered = projects
                        .iter()
                        .any(|p| p.kind == ProjectKind::Git && p.path == candidate);
                    let conflict = if registered {
                        "other-repository"
                    } else {
                        "not-empty"
                    };
                    match parent.symlink_metadata(name) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            return Ok(registered.then_some(conflict));
                        }
                        Err(e) => return Err(e),
                        Ok(m) if !m.is_dir() || m.is_symlink() => return Ok(Some(conflict)),
                        _ => (),
                    }
                    let dir = discovery::open_dir(&parent, name).map_err(|_| denied())?;
                    discovery::safe(&dir, &self.private).map_err(|_| denied())?;
                    if files::git_admin(&dir).map_err(|_| denied())? {
                        return Ok(Some(conflict));
                    }
                    let free = if registered {
                        saved_matches(
                            &dir,
                            &self.private,
                            |origin| {
                                Remote::parse(origin).is_some_and(|s| {
                                    s.host == remote.host
                                        && s.port == remote.port
                                        && s.path.strip_suffix(".git").unwrap_or(&s.path)
                                            == remote
                                                .path
                                                .strip_suffix(".git")
                                                .unwrap_or(&remote.path)
                                })
                            },
                            store.profile_dir(),
                        )
                        .unwrap_or(false)
                    } else {
                        dir.entries()?.next().transpose()?.is_none()
                    };
                    let current = discovery::open_dir(&parent, name).map_err(|_| denied())?;
                    if files::dir_id(&current).map_err(|_| denied())?
                        != files::dir_id(&dir).map_err(|_| denied())?
                    {
                        return Err(denied());
                    }
                    Ok((!free).then_some(conflict))
                })
            })
            .map_err(|_| DENIED)?;
        scope.root.checked_root()?;
        Ok(json!({"target":check}))
    }
}
