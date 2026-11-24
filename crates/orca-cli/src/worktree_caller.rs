use super::*;
use orca_remote::{CallerContext, MissingParent};
use orca_workspace::lineage::{CallerParent, Checkout, CreateParent, ParentSource};

pub(super) struct OwnerCaller {
    pub rows: Vec<(String, PathBuf)>,
    pub terminal: Option<(PathBuf, CallerParent)>,
}
impl OwnerCaller {
    pub fn read(store: &Store, p: &Project, context: &mut CallerContext) -> io::Result<Self> {
        if p.kind != orca_workspace::ProjectKind::Git {
            return Err(io::Error::other("Choose a registered Git project"));
        }
        context.env_parent_workspace = context
            .env_parent_workspace
            .take()
            .or_else(|| env::var("RUCA_WORKSPACE_ID").ok())
            .or_else(|| env::var("RUCA_WORKTREE_ID").ok());
        context.caller_terminal_handle = context
            .caller_terminal_handle
            .take()
            .or_else(|| env::var("RUCA_TERMINAL_HANDLE").ok());
        if context.cwd_parent_worktree.is_none()
            && let Ok((owner, w)) = resolve_workspace(store, Path::new("active"))
            && owner.path == p.path
            && orca_workspace::lineage::Checkout::enclosing(&env::current_dir()?)?.as_deref()
                == Some(&w.path)
        {
            context.cwd_parent_worktree = w.path.to_str().map(str::to_owned);
        }
        let rows: Vec<_> = store
            .workspaces(p, false)?
            .into_iter()
            .map(|w| (format!("{}::{}", p.runtime_id(), w.path.display()), w.path))
            .collect();
        let terminal = context
            .caller_terminal_handle
            .as_deref()
            .and_then(|handle| {
                orca_sessions::control::caller_terminal_parent(
                    store,
                    handle,
                    rows.iter().map(|(_, p)| p.as_path()),
                )
            });
        Ok(Self { rows, terminal })
    }
}

pub(super) fn prepare(
    store: &Store,
    project: &Project,
    context: &mut CallerContext,
    explicit: Option<&str>,
) -> io::Result<Option<CreateParent>> {
    let caller = OwnerCaller::read(store, project, context)?;
    let (path, source) = if let Some(selector) = explicit {
        let context = CallerContext {
            env_parent_workspace: Some(selector.to_owned()),
            ..Default::default()
        };
        let (path, _) = context.candidate(&caller.rows, None)?.map_err(|_| {
            io::Error::other("Choose an exact active Git parent in the target repository")
        })?;
        (path, ParentSource::ExplicitCliFlag)
    } else {
        match context.candidate(&caller.rows, caller.terminal.as_ref().map(|(p, _)| p))? {
            Ok(selected) => selected,
            Err(MissingParent::AmbiguousDirectory) => {
                return Err(io::Error::other(
                    "Ambiguous current directory. Choose --parent-worktree or --no-parent before creating a checkout.",
                ));
            }
            Err(missing) => {
                if missing != MissingParent::NoContext
                    || context.env_parent_workspace.is_some()
                    || context.caller_terminal_handle.is_some()
                {
                    eprintln!("ruca: creating without a parent. {}", missing.reason());
                }
                return Ok(None);
            }
        }
    };
    let current = store.published_caller_parent(&path)?;
    if explicit.is_none()
        && caller
            .terminal
            .as_ref()
            .is_some_and(|(_, record)| Some(record) != current.as_ref())
    {
        return Err(io::Error::other("Caller terminal changed before creation"));
    }
    let reference = if let Some(current) = current {
        current
    } else {
        let pin = match Checkout::read(&project.path, &path) {
            Ok(pin) => pin,
            Err(e) if explicit.is_none() && e.kind() == io::ErrorKind::Unsupported => {
                eprintln!(
                    "ruca: creating without a parent because this checkout cannot publish a Git instance"
                );
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        store.publish_caller_parent(project, &path, &pin)?
    };
    CreateParent::prepare(store, project, &path, reference, source).map(Some)
}
