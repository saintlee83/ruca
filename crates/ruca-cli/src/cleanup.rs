use crate::print;
use clap::Subcommand;
use ruca_workspace::{ProjectKind, Store, canonical_path};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
    /// Inspect or change the rules used by read-only workspace cleanup previews.
    Rules {
        #[arg(long)]
        repo: Option<PathBuf>,
        #[arg(long,conflicts_with_all=["off","reset"])]
        file: Option<PathBuf>,
        #[arg(long, conflicts_with = "reset")]
        off: bool,
        #[arg(long)]
        reset: bool,
    },
    /// Examine locally archived Git worktrees for reclaimable checkouts.
    Scan {
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Inspect retained personal chats. A missing worktree may have moved.
    OldChats,
    /// Measure retained local Codex sessions and archived sessions.
    HistoryUsage {
        #[arg(long)]
        codex_home: Option<PathBuf>,
        /// Report disk usage of distinct rollout files across live, archived and retained history.
        #[arg(long)]
        rollouts_only: bool,
    },
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Size {
    files: u64,
    bytes: u64,
    truncated: bool,
}
fn size(root: &Path) -> io::Result<Size> {
    let mut s = Size::default();
    let mut pending = vec![root.to_owned()];
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        let kind = match fs::symlink_metadata(&dir) {
            Ok(v) => v.file_type(),
            Err(e) if e.kind() == io::ErrorKind::NotFound && dir == root => return Ok(s),
            Err(e) => return Err(e),
        };
        if !kind.is_dir() {
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            seen += 1;
            if seen > 100_000 {
                s.truncated = true;
                return Ok(s);
            }
            let ty = entry.file_type()?;
            if ty.is_dir() {
                pending.push(entry.path());
            }
            if ty.is_file() {
                s.files += 1;
                s.bytes += entry.metadata()?.len();
            }
        }
    }
    Ok(s)
}
pub fn run(action: Action, store: &Store, json_output: bool) -> io::Result<()> {
    match action {
        Action::Rules {
            repo,
            file,
            off,
            reset,
        } => {
            use ruca_workspace::cleanup_policy::{Override, Rules};
            use std::io::Read;
            if let Some(file) = file {
                let mut bytes = Vec::new();
                super::open(&file)?.take(16_385).read_to_end(&mut bytes)?;
                if bytes.len() > 16_384 {
                    return Err(io::Error::other("Choose a cleanup policy up to 16 KiB"));
                }
                let rules: Rules = serde_json::from_slice(&bytes)?;
                store.set_cleanup_policy(repo.as_deref(), Some(Override::Custom { rules }))?;
            } else if off || reset {
                store.set_cleanup_policy(repo.as_deref(), off.then_some(Override::Off))?;
            }
            let (global, project) = store.cleanup_policy(repo.as_deref())?;
            let value = serde_json::json!({"global":global,"project":project});
            print(
                json_output,
                "policy",
                &value,
                [serde_json::to_string_pretty(&value)?],
            )
        }
        Action::OldChats => {
            let inventory = ruca_sessions::activity::old_chats::inventory(store)?;
            let labels = [
                format!("Personal chats — {}", inventory.summary()),
                "Read only. A folder can move. No history is marked for deletion.".to_owned(),
            ]
            .into_iter()
            .chain(inventory.groups.iter().map(|group| {
                let path = group.location.as_ref().map_or(String::new(), |path| {
                    format!(" — {} under the profile", path.display())
                });
                format!("{}  {}{path}", group.chats, group.reason.label())
            }));
            print(json_output, "inventory", &inventory, labels)
        }
        Action::HistoryUsage {
            codex_home,
            rollouts_only,
        } => {
            let root = codex_home
                .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
                .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))
                .ok_or_else(|| io::Error::other("Choose a Codex home directory"))?;
            let root = canonical_path(&root)?;
            if !root.is_dir() {
                return Err(io::Error::other("Choose a Codex home directory"));
            }
            if rollouts_only {
                let home = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
                let usage = ruca_workspace::history_usage::measure(
                    &home,
                    &std::sync::atomic::AtomicBool::new(false),
                );
                return print(
                    json_output,
                    "usage",
                    &usage,
                    [serde_json::to_string_pretty(&usage)?],
                );
            }
            let data = serde_json::json!({"root":root,"sessions":size(&root.join("sessions"))?,"archivedSessions":size(&root.join("archived_sessions"))?});
            print(
                json_output,
                "usage",
                &data,
                [serde_json::to_string_pretty(&data)?],
            )
        }
        Action::Scan { repo } => {
            let projects = match repo {
                Some(p) => vec![store.get(&p)?],
                None => store.list()?,
            };
            let mut records = vec![];
            for p in projects.into_iter().filter(|p| p.kind == ProjectKind::Git) {
                let worktrees = match store.workspaces(&p, true) {
                    Ok(rows) => rows,
                    Err(e) => {
                        records.push(serde_json::json!({"project":p.path,"error":e.to_string()}));
                        continue;
                    }
                };
                for w in worktrees {
                    let row = match store
                        .preview_removal(&p, &w.path)
                        .and_then(|v| Ok((v, size(&w.path)?)))
                    {
                        Ok((v, s)) => {
                            serde_json::json!({"project":p.path,"workspace":w.path,"plan":v,"size":s})
                        }
                        Err(e) => {
                            serde_json::json!({"project":p.path,"workspace":w.path,"error":e.to_string()})
                        }
                    };
                    records.push(row);
                }
            }
            print(
                json_output,
                "candidates",
                &records,
                [serde_json::to_string_pretty(&records)?],
            )
        }
    }
}
