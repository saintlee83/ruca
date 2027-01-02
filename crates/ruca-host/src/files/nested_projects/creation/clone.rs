//! Clone only from an exact owner-selected source to a new child directory.
//! Network I/O finishes in private staging before taking the catalog lock.
mod operation;
mod stage;
use super::super::clone_target;
use super::*;
use crate::child_tree;
pub(crate) use operation::Connection;
use operation::{Control, UNCONFIRMED};
use ruca_workspace::CloneTargetNames;
use stage::Stage;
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

struct Transfer<'a> {
    name: String,
    source: &'a Source,
    selected: &'a Selected,
    scope: &'a Scope,
    private: &'a [Handle],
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
        self.command(cwd, false)
    }

    fn command(&self, cwd: &Path, supervised: bool) -> Result<tokio::process::Command, Fault> {
        let search = ruca_workspace::diagnostics::search_path().map_err(|_| FAILED)?;
        let git = ruca_workspace::diagnostics::locate("git", &search).ok_or(FAILED)?;
        let mut cmd = if supervised {
            child_tree::transfer::command(&git)
        } else {
            child_tree::command(&git)
        }
        .map_err(|_| FAILED)?;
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
    fn transfer(&self, path: &Path, control: Option<&Control>) -> Result<(), Fault> {
        let mut cmd = self.command(path.parent().ok_or(FAILED)?, control.is_some())?;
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
        if let Some(control) = control {
            return child_tree::transfer::run(
                cmd,
                || control.cancelled(),
                || {
                    control.seal();
                },
            )
            .map_err(|_| UNCONFIRMED)
            .and_then(|ok| if ok { Ok(()) } else { Err(FAILED) });
        }
        let (_, _, ok) = tokio::runtime::Handle::current()
            .block_on(child_tree::capture(cmd, false, 0, Duration::from_secs(120)))
            .map_err(|_| FAILED)?;
        if !ok {
            return Err(FAILED);
        }
        Ok(())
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
        self.select(params)?.run(store, None)
    }

    fn select(&self, params: Value) -> Result<Transfer<'_>, Fault> {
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
        Ok(Transfer {
            name: name.to_owned(),
            source,
            selected,
            scope,
            private,
        })
    }
}

impl Transfer<'_> {
    fn run(&self, store: &Store, control: Option<&Control>) -> Result<Value, Fault> {
        let mut state = self.selected.state.try_lock().map_err(|_| {
            (
                "clone_busy",
                "A clone is already running for this destination",
            )
        })?;
        if matches!(*state, State::CloneUnconfirmed) {
            return Err(UNCONFIRMED);
        }
        let new_transfer = control.is_some() && matches!(*state, State::Missing);
        let mut stage = None;
        let result = self.publish(store, &mut state, control, &mut stage);
        // Seal failures and successful lookups before cleanup. A late
        // cancellation cannot turn a failed transfer into a successful stop.
        let cancelled = control.is_some_and(|c| !c.seal());
        let published = matches!(*state, State::Published(_));
        if result == Err(UNCONFIRMED)
            || stage.is_some_and(|s| s.cleanup(published).is_err()) && !published
        {
            *state = State::CloneUnconfirmed;
            return Err(UNCONFIRMED);
        }
        // The exclusive rename precedes final verification and the catalog
        // commit. A failure there leaves a real checkout. Keep its live pin
        // so a fresh review can retry registration without another transfer.
        if new_transfer && published && result.is_err() {
            return Err(UNCONFIRMED);
        }
        if cancelled {
            return Ok(json!({"cancelled":true}));
        }
        result
    }

    fn publish(
        &self,
        store: &Store,
        state: &mut State,
        control: Option<&Control>,
        stage: &mut Option<Stage>,
    ) -> Result<Value, Fault> {
        let (source, scope, private, name, selected) = (
            self.source,
            self.scope,
            self.private,
            self.name.as_str(),
            self.selected,
        );
        let parent = root(scope).map_err(|_| DENIED)?;
        let staged = match &*state {
            State::Published(_) => None,
            State::Missing => {
                if child(&parent, name).map_err(|_| OCCUPIED)?.is_some() {
                    return Err(OCCUPIED);
                }
                source.check(private)?;
                if control.is_some_and(Control::cancelled) {
                    return Err(FAILED);
                }
                if control.is_some() {
                    Stage::check_profile(store, private).map_err(|_| DENIED)?;
                }
                let mut prepared =
                    PreparedProject::new(store, ProjectKind::Folder).map_err(|_| FAILED)?;
                if control.is_some() {
                    *stage =
                        Some(Stage::pin(&mut prepared, store, private).map_err(|_| UNCONFIRMED)?);
                }
                source.transfer(&prepared.staging_path(), control)?;
                if control.is_some_and(Control::cancelled) {
                    return Err(FAILED);
                }
                source.check(private)?;
                let dir = prepared.directory().map_err(|_| FAILED)?;
                if let Some(s) = stage.as_mut() {
                    s.capture(&dir, private).map_err(|_| UNCONFIRMED)?;
                }
                source.verify(&dir, private, store).map_err(|_| FAILED)?;
                if let Some(s) = stage.as_ref() {
                    s.check().map_err(|_| UNCONFIRMED)?;
                }
                Some(prepared)
            }
            _ => return Err(OCCUPIED),
        };
        if control.is_some_and(Control::cancelled) {
            return Err(FAILED);
        }
        let project = selected
            .registration
            .register_with(store, None, |registered| {
                // The catalog lock can take time. Recheck the transfer and
                // atomically close cancellation before the exclusive rename.
                if let Some(s) = stage.as_ref() {
                    source.check(private).map_err(|_| denied())?;
                    s.check()?;
                }
                if control.is_some_and(|c| !c.seal()) {
                    return Err(denied());
                }
                selected.create_or_verify(
                    || {
                        Ok((
                            staged.ok_or_else(denied)?,
                            stage.as_mut().and_then(Stage::take_verified),
                        ))
                    },
                    scope,
                    private,
                    name,
                    state,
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
                _ if e
                    .get_ref()
                    .and_then(|err| err.downcast_ref::<Failure>())
                    .is_some_and(|failure| failure.0 == "cloneStageChanged") =>
                {
                    UNCONFIRMED
                }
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
