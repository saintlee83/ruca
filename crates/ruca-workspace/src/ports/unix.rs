use super::Listener;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

pub(super) fn record(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    data.split(|&b| b == 0).filter_map(|f| {
        let f = f.strip_prefix(b"\n").unwrap_or(f);
        let (field, data) = f.split_first()?;
        Some((*field, data))
    })
}
pub(super) async fn lsof(args: &[&str]) -> io::Result<Vec<u8>> {
    let mut child = tokio::process::Command::new("lsof")
        .args(["-w", "-nP", "-a"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = child.stdout.take().expect("piped lsof output");
    let query = async {
        let mut data = Vec::new();
        pipe.take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut data)
            .await?;
        if data.len() > 8 * 1024 * 1024 {
            return Err(io::Error::other("Listening process snapshot exceeds 8 MiB"));
        }
        let status = child.wait().await?;
        // lsof returns 1 for unmatched selection terms even when it also found other live PIDs.
        if !(status.success() || status.code() == Some(1)) {
            return Err(io::Error::other(format!("lsof failed with {status}")));
        }
        Ok(data)
    };
    tokio::time::timeout(Duration::from_secs(8), query)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lsof request timed out"))?
}
// lsof escapes path bytes using the active locale. Look up the actual cwd by PID.
#[cfg(target_os = "linux")]
fn current_directory(pid: u32, _display: &[u8]) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let proc_path = format!("/proc/{pid}/cwd");
    let dir = std::fs::read_link(&proc_path).ok()?;
    let observed = std::fs::metadata(proc_path).ok()?;
    let named = std::fs::metadata(&dir).ok()?;
    (observed.dev() == named.dev() && observed.ino() == named.ino()).then_some(dir)
}
#[cfg(target_os = "macos")]
fn current_directory(pid: u32, _display: &[u8]) -> Option<PathBuf> {
    use std::{ffi::OsString, mem::MaybeUninit, os::unix::ffi::OsStringExt};
    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
    let len = size_of::<libc::proc_vnodepathinfo>() as i32;
    // The kernel fills the full vnodepathinfo record or reports a short/failed read.
    if unsafe {
        libc::proc_pidinfo(
            pid.try_into().ok()?,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    } != len
    {
        return None;
    }
    use std::os::unix::fs::MetadataExt;
    let node = unsafe { info.assume_init() }.pvi_cdir;
    let bytes = node.vip_path.as_flattened();
    let end = bytes.iter().position(|&c| c == 0)?;
    let dir = PathBuf::from(OsString::from_vec(
        bytes[..end].iter().map(|&c| c as u8).collect(),
    ));
    let named = std::fs::metadata(&dir).ok()?;
    (u64::from(node.vip_vi.vi_stat.vst_dev) == named.dev()
        && node.vip_vi.vi_stat.vst_ino == named.ino())
    .then_some(dir)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn current_directory(_pid: u32, display: &[u8]) -> Option<PathBuf> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    Some(PathBuf::from(OsStr::from_bytes(display)))
}

pub async fn processes(root: &Path) -> io::Result<BTreeMap<u32, PathBuf>> {
    working_directories(root, None).await
}
async fn working_directories(
    root: &Path,
    pids: Option<&str>,
) -> io::Result<BTreeMap<u32, PathBuf>> {
    let uid = unsafe { libc::getuid() }.to_string();
    let mut args = vec!["-u", &uid, "-d", "cwd", "-F0pn"];
    if let Some(pids) = pids {
        args.extend(["-p", pids]);
    }
    let dirs = lsof(&args).await?;
    let mut cwd = BTreeMap::new();
    let mut current = None;
    for (field, v) in record(&dirs) {
        match field {
            b'p' => {
                current = std::str::from_utf8(v)
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
            }
            b'n' => {
                if let Some(pid) = current
                    && let Some(dir) = current_directory(pid, v)
                    && dir.starts_with(root)
                {
                    cwd.insert(pid, dir);
                }
            }
            _ => (),
        }
    }
    Ok(cwd)
}
pub(super) async fn list(
    root: &Path,
    wanted: Option<(u32, u16)>,
) -> io::Result<BTreeSet<Listener>> {
    let uid = unsafe { libc::getuid() }.to_string();
    let pid = wanted.map(|(pid, _)| pid.to_string());
    let mut args = vec!["-u", &uid, "-iTCP", "-sTCP:LISTEN", "-F0pn"];
    if let Some(pid) = &pid {
        args.extend(["-p", pid]);
    }
    // Few processes listen, so only their folders are looked up.
    let data = lsof(&args).await?;
    let mut listening = Vec::new();
    let mut selected = None;
    for (field, v) in record(&data) {
        match field {
            b'p' => {
                selected = std::str::from_utf8(v)
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
            }
            b'n' => {
                if let Some(pid) = selected
                    && let Some((host, port)) =
                        std::str::from_utf8(v).ok().and_then(|v| v.rsplit_once(':'))
                    && let Ok(port) = port.parse::<u16>()
                    && wanted.is_none_or(|v| v == (pid, port))
                {
                    listening.push((pid, port, host.trim_matches(['[', ']']).to_owned()));
                }
            }
            _ => (),
        }
    }
    let pids: BTreeSet<_> = listening.iter().map(|l| l.0.to_string()).collect();
    let mut cwd = BTreeMap::new();
    for group in pids.into_iter().collect::<Vec<_>>().chunks(128) {
        cwd.extend(working_directories(root, Some(&group.join(","))).await?);
    }
    let rows = listening
        .into_iter()
        .filter_map(|(pid, port, address)| {
            Some(Listener {
                pid,
                port,
                address,
                cwd: cwd.get(&pid)?.clone(),
            })
        })
        .collect();
    Ok(rows)
}
