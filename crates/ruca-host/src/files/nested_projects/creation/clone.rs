//! Clone only from an exact owner-selected source to a new child directory.
//! Network I/O finishes in private staging before taking the catalog lock.
use super::super::clone_target;
use super::*;
use crate::child_tree;
use ruca_workspace::CloneTargetNames;
use std::{process::Stdio, time::Duration};

pub(crate) struct Source {
    requested: String,
    origin: String,
    local: Option<Checkout>,
}
pub(crate) struct Clones {
    destinations: Creations,
    sources: BTreeMap<PathBuf, Source>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CloneRequest {
    url: String,
    destination: PathBuf,
    folder_name: Option<String>,
}

const FAILED: Fault = (
    "clone_failed",
    "The approved Git clone could not be completed",
);
const OCCUPIED: Fault = (
    "clone_target_taken",
    "The approved destination must be absent or an already registered matching clone",
);

fn local_checkout(path: &Path, private: &[Handle]) -> io::Result<Checkout> {
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    discovery::safe(&dir, private).map_err(|_| denied())?;
    checkout(&dir, ProjectKind::Git, private)
}

impl Source {
    pub(crate) fn capture(requested: String, dest: &Path, private: &[Handle]) -> Result<Self> {
        let (origin, local) = if Path::new(&requested).is_absolute() {
            ensure!(
                !requested.chars().any(char::is_control),
                "Invalid clone source"
            );
            let path = ruca_workspace::canonical_path(Path::new(&requested))?;
            ensure!(
                !dest.starts_with(&path) && !path.starts_with(dest),
                "Keep the clone separate from the source"
            );
            let pin = local_checkout(&path, private)?;
            (
                path.to_str()
                    .context("Use a UTF-8 clone source")?
                    .to_owned(),
                Some(pin),
            )
        } else {
            ensure!(
                clone_target::valid_https(&requested),
                "Choose a credential-free HTTPS URL or an absolute local checkout"
            );
            (requested.clone(), None)
        };
        Ok(Self {
            requested,
            origin,
            local,
        })
    }
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    pub(crate) fn check(&self, private: &[Handle]) -> Result<(), Fault> {
        if let Some(pin) = &self.local
            && local_checkout(Path::new(&self.origin), private)
                .as_ref()
                .ok()
                != Some(pin)
        {
            return Err(DENIED);
        }
        Ok(())
    }
    pub(crate) fn git(&self, cwd: &Path) -> Result<tokio::process::Command, Fault> {
        let search = ruca_workspace::diagnostics::search_path().map_err(|_| FAILED)?;
        let git = ruca_workspace::diagnostics::locate("git", &search).ok_or(FAILED)?;
        let mut cmd = child_tree::command(&git).map_err(|_| FAILED)?;
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        cmd.current_dir(cwd)
            .env_clear()
            .env("PATH", search)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env(
                "GIT_ALLOW_PROTOCOL",
                if self.local.is_some() {
                    "file"
                } else {
                    "https"
                },
            )
            .stdin(Stdio::null())
            .arg("-c")
            .arg(format!("core.hooksPath={null}"))
            .args([
                "-c",
                "credential.helper=",
                "-c",
                "http.followRedirects=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
            ]);
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        Ok(cmd)
    }
    fn prepare(&self, store: &Store) -> Result<PreparedProject, Fault> {
        let prepared = PreparedProject::new(store, ProjectKind::Folder).map_err(|_| FAILED)?;
        let path = prepared.staging_path();
        let mut cmd = self.git(path.parent().ok_or(FAILED)?)?;
        cmd.args([
            "clone",
            "--no-local",
            "--no-recurse-submodules",
            "--template=",
            "--quiet",
            "--",
        ])
        .arg(&self.origin)
        .arg("project");
        let (_, _, ok) = tokio::runtime::Handle::current()
            .block_on(child_tree::capture(cmd, false, 0, Duration::from_secs(120)))
            .map_err(|_| FAILED)?;
        if !ok {
            return Err(FAILED);
        }
        Ok(prepared)
    }

    fn verify(&self, dir: &Dir, private: &[Handle], store: &Store) -> io::Result<()> {
        if clone_target::saved_matches(
            dir,
            private,
            |url| {
                url == self.origin
                    || (self.local.is_some() && Path::new(url) == Path::new(&self.origin))
            },
            store.profile_dir(),
        )? {
            Ok(())
        } else {
            Err(denied())
        }
    }
}

impl Clones {
    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut targets = args.to_vec();
        for a in targets.chunks_exact_mut(3) {
            a[0] = "git".into();
        }
        let destinations = Creations::open(store, &targets, credentials)?;
        let mut sources = BTreeMap::new();
        for a in args.chunks_exact(3) {
            let requested = a[0].clone();
            let dest = ruca_workspace::canonical_path(Path::new(&a[1]))?.join(&a[2]);
            let source = Source::capture(requested, &dest, &destinations.roots.private)?;
            sources.insert(dest, source);
        }
        Ok(Self {
            destinations,
            sources,
        })
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.sources.is_empty()
    }

    pub(crate) fn clone_repo(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        if !params.is_object() {
            return Err(INVALID);
        }
        let req: CloneRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        let names = CloneTargetNames::new(Path::new(&req.url), req.folder_name.as_deref())
            .map_err(|_| INVALID)?;
        let name = names.folder_name();
        if !name_ok(name) || !req.destination.is_absolute() {
            return Err(INVALID);
        }
        let dest = req.destination.join(name);
        let source = self
            .sources
            .get(&dest)
            .filter(|s| s.requested == req.url)
            .ok_or(DENIED)?;
        let scope = self
            .destinations
            .roots
            .scopes
            .get(&req.destination)
            .ok_or(DENIED)?;
        let selected = self.destinations.selected.get(&dest).ok_or(DENIED)?;
        let private = &self.destinations.roots.private;
        let mut state = selected.state.try_lock().map_err(|_| {
            (
                "clone_busy",
                "A clone is already running for this destination",
            )
        })?;
        let parent = root(scope).map_err(|_| DENIED)?;
        let staged = match &*state {
            State::Published(_) => None,
            State::Missing => {
                if child(&parent, name).map_err(|_| OCCUPIED)?.is_some() {
                    return Err(OCCUPIED);
                }
                source.check(private)?;
                let prepared = source.prepare(store)?;
                source.check(private)?;
                source
                    .verify(&prepared.directory().map_err(|_| FAILED)?, private, store)
                    .map_err(|_| FAILED)?;
                Some(prepared)
            }
            _ => return Err(OCCUPIED),
        };
        let project = selected
            .registration
            .register_with(store, None, |registered| {
                selected.create_or_verify(
                    || staged.ok_or_else(denied),
                    scope,
                    private,
                    name,
                    &mut state,
                    registered,
                )?;
                let published = child(&root(scope)?, name)?.ok_or_else(denied)?;
                source.verify(&published, private, store)?;
                let current = checkout(&published, ProjectKind::Git, private)?;
                if !matches!(&*state, State::Published(pin) if current == *pin) {
                    return Err(denied());
                }
                Ok(())
            })
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => DENIED,
                io::ErrorKind::CrossesDevices => (
                    "clone_cross_device",
                    "Keep the destination and profile on the same filesystem",
                ),
                _ => FAILED,
            })?;
        Ok(json!({"repo":crate::catalog::repository(&project)}))
    }
}
