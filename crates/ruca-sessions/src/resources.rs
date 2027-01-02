//! Read only live PTY trees whose launch-directory identity matches a selected worktree.
pub(crate) mod children;
mod native;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod reader;
#[cfg(all(test, unix))]
mod sampling_tests;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod turn_tree;
use super::*;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use reader::reads_keys;
use std::collections::{BTreeMap, HashSet};

const MAX_PIDS: usize = 8192;
#[derive(Clone, Copy)]
struct Raw {
    parent: Option<u32>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    group: u32,
    born: u64,
    cpu_ns: u64,
    memory: u64,
    at: Instant,
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn invalid_sample() -> io::Error {
    io::Error::other("Invalid process resource counter")
}
/// When the process started, on a clock of its system: with its ID it names one process.
pub fn birth(pid: u32) -> Option<u64> {
    native::read(pid).ok().map(|r| r.born)
}

/// The processes from `pid` up to `root` and with it, or nothing when it does not run below it.
pub(crate) fn ancestry(root: (u32, u64), pid: u32) -> Option<Vec<u32>> {
    let mut chain = vec![pid];
    let mut row = native::read(pid).ok()?;
    let mut at = pid;
    while at != root.0 {
        let parent = row.parent.filter(|_| chain.len() < 64)?;
        let above = native::read(parent).ok()?;
        // Its parent is gone, and another process has the number.
        if above.born > row.born {
            return None;
        }
        chain.push(parent);
        (at, row) = (parent, above);
    }
    (row.born == root.1).then_some(chain)
}

/// Use the same kernel clock for the headless app row and its selected PTY trees.
#[cfg(target_os = "macos")]
pub fn current_cpu_clock() -> io::Result<(Instant, u64)> {
    let sample = native::read(std::process::id())?;
    Ok((sample.at, sample.cpu_ns))
}

pub struct Root {
    pub session: Uuid,
    pub workspace: usize,
    pub pid: u32,
    born: u64,
    pub chat: Option<(Uuid, String)>,
}
pub struct Measured {
    pub root: Root,
    pub cpu: f64,
    pub memory: u64,
}
pub struct Report {
    pub rows: Vec<Measured>,
    pub missing_terminals: usize,
    pub missing_chats: usize,
}

/// Reuse one sampler across local polls. It keeps only bounded in-memory
/// file metadata for confirmed final sessions, never a connection or a
/// process identity. Platforms without a reliable change stamp rescan.
#[derive(Default)]
pub struct Sampler {
    finished: activity::Finished,
}

impl Sampler {
    pub fn measure(
        &mut self,
        profile: &Path,
        dirs: &[(&Path, &fs::File)],
        include_chats: bool,
    ) -> io::Result<Report> {
        let report = measure_with(profile, dirs, include_chats, Some(&mut self.finished));
        if report.is_err() {
            self.finished = activity::Finished::default();
        }
        report
    }
}

type Trees = BTreeMap<Uuid, BTreeMap<u32, Raw>>;

fn collect(roots: &[Root], boundaries: &HashSet<(u32, u64)>) -> io::Result<Trees> {
    let mut out = Trees::new();
    if roots.is_empty() {
        return Ok(out);
    }
    // ToolHelp captures parent/child IDs at one point in time. A PID born after
    // that point cannot denote a child from that snapshot.
    #[cfg(windows)]
    let latest = ((SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos()
        / 100) as u64)
        .saturating_add(116444736000000000);
    #[cfg(not(windows))]
    let latest = u64::MAX;
    children::with_children(|lookup| {
        let mut seen: HashSet<_> = roots.iter().map(|r| r.pid).collect();
        for root in roots {
            let Ok(first) = native::read(root.pid) else {
                continue;
            };
            if first.born != root.born {
                continue;
            }
            let mut rows = BTreeMap::from([(root.pid, first)]);
            let mut stack = vec![(root.pid, first.born)];
            while let Some((pid, born)) = stack.pop() {
                if birth(pid) != Some(born) {
                    continue;
                }
                let next_pids = match lookup(pid) {
                    Ok(pids) => pids,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                };
                for next in next_pids {
                    if seen.contains(&next) {
                        continue;
                    }
                    let Ok(data) = native::read(next) else {
                        continue;
                    };
                    if data.parent.is_some_and(|p| p != pid)
                        || data.born < born
                        || data.born > latest
                        || boundaries.contains(&(next, data.born))
                    {
                        continue;
                    }
                    seen.insert(next);
                    if seen.len() > MAX_PIDS {
                        return Err(invalid("Selected process tree exceeds its sampling limit"));
                    }
                    rows.insert(next, data);
                    stack.push((next, data.born));
                }
            }
            if birth(root.pid) == Some(root.born) {
                out.insert(root.session, rows);
            }
        }
        Ok(out)
    })
}

// The per-session store is immutable with respect to these identities after startup.
pub(crate) fn identity(session: &Session) -> io::Result<Option<(u32, u64, u32, u64)>> {
    let known:bool=session.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='resource_root' AND type='table')",
        [],|r|r.get(0)).map_err(db_err)?;
    if !known {
        return Ok(None);
    }
    session.db.query_row(
        "SELECT worker,worker_born,pid,born FROM resource_root WHERE EXISTS(SELECT 1 FROM session WHERE state='running')",
        [],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
        .optional().map_err(db_err)
}

/// The program a running session started, by process ID and birth.
pub(crate) fn program(session: &Session) -> io::Result<Option<(u32, u64)>> {
    Ok(identity(session)?.map(|(_, _, pid, born)| (pid, born)))
}

/// The file that the program a session was opened for runs now, where that can be told. A shell
/// can have become another program.
pub fn own_program(session: &Session) -> Option<PathBuf> {
    let (pid, born) = program(session).ok()??;
    native::executable(pid).filter(|_| birth(pid) == Some(born))
}

/// Whether a program goes by this name, or by the name and a platform after it.
fn is_program(path: &Path, name: &str) -> bool {
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    // Linux adds that the file was replaced: `codex (deleted)`.
    file.split(['-', ' ']).next() == Some(name)
        // Claude Code's installer names the file by its version: `claude/versions/2.1.358`.
        || path
            .parent()
            .is_some_and(|folder| folder.ends_with(Path::new(name).join("versions")))
}

/// The processes of this session whose program goes by this name, without what one of them started.
pub fn find_programs(session: &Session, name: &str) -> Vec<(u32, u64)> {
    let Ok(Some((pid, born))) = program(session) else {
        return vec![];
    };
    let root = Root {
        session: session.id,
        workspace: 0,
        pid,
        born,
        chat: None,
    };
    let Ok(mut trees) = collect(&[root], &HashSet::new()) else {
        return vec![];
    };
    let rows = trees.remove(&session.id).unwrap_or_default();
    let named: HashSet<u32> = (rows.keys().copied())
        .filter(|pid| native::executable(*pid).is_some_and(|path| is_program(&path, name)))
        .collect();
    let started = |pid| {
        let above = |pid: &u32| rows.get(pid)?.parent;
        std::iter::successors(above(&pid), above).any(|pid| named.contains(&pid))
    };
    (rows.iter())
        .filter(|(pid, _)| named.contains(pid) && !started(**pid))
        .map(|(pid, row)| (*pid, row.born))
        .collect()
}

/// Evidence about the original program only. Do not infer an agent from the
/// terminal's mutable title, screen text, process arguments or an unrelated PID.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessInspection {
    pub handle: Uuid,
    pub state: State,
    pub launch_agent: Option<String>,
    pub is_running_agent: bool,
    pub verified: bool,
    pub has_child_processes: bool,
    pub child_process_evidence: &'static str,
    pub foreground_process: Option<String>,
}

impl Session {
    pub fn inspect_process(&self, children_requested: bool) -> io::Result<ProcessInspection> {
        let info = self.info()?;
        let recorded:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('workspace_activity') WHERE name='launch_agent')",[],|r|r.get(0)).map_err(db_err)?;
        let launch_agent = if recorded {
            self.db
                .query_row(
                    "SELECT launch_agent FROM workspace_activity WHERE interactive=1",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(db_err)?
                .flatten()
        } else {
            None
        };
        let mut out = ProcessInspection {
            handle: info.id,
            state: info.state,
            launch_agent,
            is_running_agent: false,
            verified: false,
            has_child_processes: false,
            child_process_evidence: "unverifiable",
            foreground_process: None,
        };
        if out.state != State::Running {
            return Ok(out);
        }
        let Some((worker, worker_born, pid, born)) = identity(self)? else {
            return Ok(out);
        };
        let same = || birth(worker) == Some(worker_born) && birth(pid) == Some(born);
        if !same() {
            return Ok(out);
        }
        let verdict = if children_requested {
            children::with_children(|lookup| {
                let pids = lookup(pid)?;
                if pids.is_empty() {
                    return Ok(false);
                }
                for child in pids {
                    let child = native::read(child)?;
                    if child.parent.is_none_or(|p| p == pid) && child.born >= born {
                        return Ok(true);
                    }
                }
                Err(io::Error::other("Terminal child list changed"))
            })
            .ok()
        } else {
            None
        };
        if same() && self.info()?.state == State::Running {
            out.verified = true;
            out.is_running_agent = out.launch_agent.is_some();
            if let Some(has_children) = verdict {
                out.has_child_processes = has_children;
                out.child_process_evidence = if has_children {
                    "children"
                } else {
                    "no-children"
                };
            }
        }
        Ok(out)
    }
}

pub fn measure(
    profile: &Path,
    dirs: &[(&Path, &fs::File)],
    include_chats: bool,
) -> io::Result<Report> {
    measure_with(profile, dirs, include_chats, None)
}

fn measure_with(
    profile: &Path,
    dirs: &[(&Path, &fs::File)],
    include_chats: bool,
    finished: Option<&mut activity::Finished>,
) -> io::Result<Report> {
    let mut roots = Vec::new();
    let mut result = Report {
        rows: vec![],
        missing_terminals: 0,
        missing_chats: 0,
    };
    // Even when a terminal starts another managed PTY, its worker belongs to the other
    // session. Only read local identity records for this boundary, never its process details.
    let mut boundaries = HashSet::new();
    let unreadable = activity::visit_bound_with(
        profile,
        dirs,
        include_chats,
        finished,
        |session| {
            if let Some((worker, born, _, _)) = identity(session)? {
                boundaries.insert((worker, born));
            }
            Ok(())
        },
        |workspace, s, interactive, _, cwd, chats| {
            if !interactive && !include_chats {
                return Ok(());
            }
            match s.info() {
                Ok(info) if info.state == State::Running => {}
                Ok(_) => return Ok(()),
                Err(_) => {
                    result.missing_terminals += 1;
                    return Ok(());
                }
            }
            let chat = if interactive {
                None
            } else {
                let Some(db) = chats else { return Ok(()) };
                let row: Option<(String, String)> = db
                    .query_row(
                        "SELECT c.id,c.provider FROM chats c JOIN turns t ON t.chat=c.id
                    WHERE c.cwd=?1 AND t.session=?2 AND t.state='running'",
                        params![cwd, s.id.to_string()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(db_err)?;
                let Some((id, provider)) = row else {
                    return Ok(());
                };
                Some((id.parse().map_err(io::Error::other)?, provider))
            };
            if let Some((_, _, pid, born)) = identity(&s)? {
                if roots.len() >= 512 {
                    return Err(invalid("Too many selected live terminal roots"));
                }
                roots.push(Root {
                    session: s.id,
                    workspace,
                    pid,
                    born,
                    chat,
                });
            } else if interactive {
                result.missing_terminals += 1;
            } else {
                result.missing_chats += 1;
            }
            Ok(())
        },
    )?;
    result.missing_terminals += unreadable.len();
    if roots.is_empty() {
        return Ok(result);
    }
    if !unreadable.is_empty() {
        // The worker of a session that cannot be read is still not its parent terminal's.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        for tree in collect(&roots, &boundaries)?.into_values() {
            let workers = tree
                .into_iter()
                .filter(|(pid, _)| turn_tree::is_worker(*pid).unwrap_or(true));
            boundaries.extend(workers.map(|(pid, row)| (pid, row.born)));
        }
        // shortcut: nothing tells such a worker here; read its arguments when Windows needs it.
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return Err(invalid(
            "A session cannot be read, so what the others use is not known",
        ));
    }
    let before = collect(&roots, &boundaries)?;
    thread::sleep(Duration::from_millis(200));
    let mut after = collect(&roots, &boundaries)?;
    for root in roots {
        let (Some(previous), Some(current)) =
            (before.get(&root.session), after.remove(&root.session))
        else {
            if root.chat.is_some() {
                result.missing_chats += 1;
            } else {
                result.missing_terminals += 1;
            }
            continue;
        };
        let mut cpu = 0.0;
        let mut memory = 0u64;
        for (pid, sample) in current {
            memory = memory.saturating_add(sample.memory);
            if let Some(first) = previous.get(&pid).filter(|r| r.born == sample.born) {
                let interval = sample.at.duration_since(first.at).as_nanos();
                if interval != 0 {
                    cpu +=
                        sample.cpu_ns.saturating_sub(first.cpu_ns) as f64 * 100.0 / interval as f64;
                }
            }
        }
        result.rows.push(Measured { root, cpu, memory });
    }
    Ok(result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn resource_tree_respects_kernel_birth_and_nested_session_boundaries() -> io::Result<()> {
        // The fixture process owns just this sleeping child during this test.
        let mut child = Command::new("/bin/sleep").arg("10").spawn()?;
        let result = (|| {
            let pid = std::process::id();
            let child_pid = child.id();
            let born = birth(pid).ok_or_else(invalid_sample)?;
            let child_born = birth(child_pid).ok_or_else(invalid_sample)?;
            let root = Root {
                session: Uuid::new_v4(),
                workspace: 0,
                pid,
                born,
                chat: None,
            };
            let roots = [root];
            let found = collect(&roots, &HashSet::new())?;
            let tree = &found[&roots[0].session];
            assert!(tree.contains_key(&child_pid));
            assert!(tree[&pid].memory > 0);
            let boundary = HashSet::from([(child_pid, child_born)]);
            assert!(!collect(&roots, &boundary)?[&roots[0].session].contains_key(&child_pid));
            let program = |pid| native::executable(pid).unwrap();
            assert!(program(child_pid).starts_with("/") && program(child_pid) != program(pid));
            let mut stale = roots;
            stale[0].born += 1;
            assert!(collect(&stale, &boundary)?.is_empty());
            Ok(())
        })();
        let _ = child.kill();
        child.wait()?;
        result
    }

    #[test]
    fn a_program_is_known_by_its_file_or_by_the_folder_of_its_versions() {
        for (path, claude) in [
            ("/opt/bin/claude", true),
            ("/opt/bin/claude-linux-x64 (deleted)", true),
            ("/home/me/.local/share/claude/versions/2.1.358", true),
            ("/home/claude/project/versions/2.1.358", false),
            ("/home/claude/bin/node", false),
        ] {
            assert_eq!(is_program(Path::new(path), "claude"), claude, "{path}");
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn resource_tree_windows_reads_creation_clock_working_set_and_cpu() -> io::Result<()> {
    let pid = std::process::id();
    let first = native::read(pid)?;
    assert!(first.born > 116_444_736_000_000_000 && first.memory > 0);
    let root = Root {
        session: Uuid::new_v4(),
        workspace: 0,
        pid,
        born: first.born,
        chat: None,
    };
    let id = root.session;
    let sampled = collect(&[root], &HashSet::new())?;
    assert!(sampled[&id][&pid].cpu_ns >= first.cpu_ns);
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn resource_tree_macos_counter_matches_process_clock_under_translation() -> io::Result<()> {
    fn clock() -> io::Result<u64> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
    }
    let (_, start) = current_cpu_clock()?;
    let start_ns = clock()?;
    let mut delta = 0;
    while delta < 30_000_000 {
        delta = clock()?.saturating_sub(start_ns);
    }
    let measured = current_cpu_clock()?.1.saturating_sub(start);
    assert!(
        measured >= delta / 2 && measured < delta * 2,
        "kernel={measured}ns process={delta}ns"
    );
    Ok(())
}
