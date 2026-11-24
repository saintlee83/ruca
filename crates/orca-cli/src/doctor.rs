use crate::{print, resolve_workspace};
use orca_terminal::agents;
use orca_workspace::Store;
use serde_json::json;
use std::{env, io, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};

fn locate(tool: &str, search: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    if search.is_empty() {
        return None;
    }
    which::which_in_global(tool, Some(search)).ok()?.next()
}

fn manifests(dir: &cap_std::fs::Dir) -> io::Result<Vec<&'static str>> {
    use cap_fs_ext::DirExt;
    let mut found = Vec::new();
    let files = [
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        "Gemfile",
        "compose.yaml",
        "devcontainer.json",
    ];
    for file in files {
        match dir.symlink_metadata(file) {
            Ok(m) if m.is_file() => found.push(file),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    if let Ok(parent) = dir.open_dir_nofollow(".devcontainer")
        && parent
            .symlink_metadata("devcontainer.json")
            .is_ok_and(|m| m.is_file())
    {
        found.push(".devcontainer/devcontainer.json");
    }
    Ok(found)
}

pub fn report(store: &Store, worktree: Option<&Path>, json_output: bool) -> io::Result<()> {
    let path = env::var_os("PATH").unwrap_or_default();
    let search = env::join_paths(env::split_paths(&path).filter(|dir| dir.is_absolute()))
        .map_err(io::Error::other)?;
    let mut tools = std::collections::BTreeMap::new();
    for tool in ["git", "ssh", "tmux", "pwsh", "bash", "cargo", "node"] {
        tools.insert(tool, locate(tool, &search));
    }
    let checkout = if let Some(path) = worktree {
        let (project, workspace) = resolve_workspace(store, path)?;
        let dir =
            cap_std::fs::Dir::open_ambient_dir(&workspace.path, cap_std::ambient_authority())?;
        let mut checks = Vec::new();
        for required in orca_workspace::manifest_tools::required(&dir)? {
            let found = tools
                .entry(required.command)
                .or_insert_with(|| locate(required.command, &search))
                .is_some();
            let mut check = json!({
                "id": format!("tool.{}", required.command), "category":"tools",
                "status": if found { "pass" } else { "fail" },
                "message": format!("{} {} on PATH (required by {}).", required.command,
                    if found { "found" } else { "missing" }, required.marker)
            });
            if !found {
                check["remediation"] =
                    format!("Install {} for this workspace.", required.command).into();
            }
            checks.push(check);
        }
        Some(json!({
            "path":workspace.path, "kind":project.kind, "branch":workspace.branch, "head":workspace.head,
            "manifests":manifests(&dir)?, "ok":checks.iter().all(|c|c["status"]!="fail"), "checks":checks
        }))
    } else {
        None
    };
    let result = json!({
        "platform":env::consts::OS, "architecture":env::consts::ARCH, "rucaVersion":env!("CARGO_PKG_VERSION"),
        "logicalCpus":std::thread::available_parallelism().ok().map(|n|n.get()), "profile":store.profile_dir(),
        "registeredProjects":store.list()?.len(), "tools":tools, "agents":agents::installed(), "workspace":checkout
    });
    print(
        json_output,
        "doctor",
        &result,
        [serde_json::to_string_pretty(&result)?],
    )
}

async fn limited(reader: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    reader.take(8193).read_to_end(&mut result).await?;
    if result.len() > 8192 {
        return Err(io::Error::other("Version response exceeded 8 KiB"));
    }
    Ok(result)
}

pub fn agent_version(agent: &str, json_output: bool) -> io::Result<()> {
    let installed = agents::installed()
        .into_iter()
        .find(|a| a.id == agent)
        .ok_or_else(|| io::Error::other("Agent is not installed"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let version = runtime.block_on(async {
        let mut child = tokio::process::Command::new(&installed.executable)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (stdout, stderr, status) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(limited(stdout), limited(stderr), child.wait())
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Agent version check timed out"))??;
        if !status.success() {
            return Err(io::Error::other(format!(
                "Agent version check exited with {status}"
            )));
        }
        let line = stdout
            .split(|&b| b == b'\n')
            .chain(stderr.split(|&b| b == b'\n'))
            .filter_map(|bytes| std::str::from_utf8(bytes).ok())
            .map(str::trim)
            .find(|line| {
                !line.is_empty() && line.len() <= 512 && !line.chars().any(char::is_control)
            })
            .ok_or_else(|| io::Error::other("Agent returned no readable version line"))?;
        Ok::<_, io::Error>(line.to_owned())
    })?;
    let data = json!({"agent":agent,"executable":installed.executable,"version":version});
    print(json_output, "agent", &data, [version])
}
