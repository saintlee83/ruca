//! Local Windows IP Helper records provide the socket owner. Query cwd only for
//! live candidate processes whose Windows user matches the CLI user's token.
use super::{Listener, http_status_line};
use crate::{Store, canonical_path};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    time::Duration,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, Uid, UpdateKind};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_SUPPORTED, WAIT_TIMEOUT},
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6},
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, SYNCHRONIZE},
    System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Socket {
    pid: u32,
    local: SocketAddr,
    peer: SocketAddr,
    state: u32,
}

// IP Helper returns a count followed by one naturally aligned row array.
// Use only these two Win32 POD layouts and check the returned byte capacity.
fn rows<T: Copy>(buf: &[u32], offset: usize) -> io::Result<&[T]> {
    let count = *buf
        .first()
        .ok_or_else(|| io::Error::other("Empty TCP table"))? as usize;
    if offset > size_of_val(buf) || count > (size_of_val(buf) - offset) / size_of::<T>() {
        return Err(io::Error::other("Incomplete TCP table"));
    }
    Ok(unsafe { std::slice::from_raw_parts(buf.as_ptr().byte_add(offset).cast(), count) })
}

fn sockets(ipv6: bool, class: TCP_TABLE_CLASS) -> io::Result<Vec<Socket>> {
    let mut buf = vec![0u32; 256];
    for _ in 0..4 {
        let mut bytes = size_of_val(buf.as_slice()) as u32;
        let status = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut bytes,
                0,
                if ipv6 { AF_INET6 } else { AF_INET }.into(),
                class,
                0,
            )
        };
        if status == ERROR_NOT_SUPPORTED && ipv6 {
            return Ok(Vec::new());
        }
        if status == ERROR_INSUFFICIENT_BUFFER && bytes <= 8 * 1024 * 1024 {
            buf.resize((bytes as usize).div_ceil(4), 0);
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let port = |p: u32| u16::from_be(p as u16);
        if ipv6 {
            let addr = |ip, p, zone| {
                let ip = Ipv6Addr::from(ip);
                // ::1 has just one node-local destination. Some Windows providers attach an
                // internal scope value to ::1 even though getsockname() reports zero.
                let zone = if ip.is_loopback() || ip.is_unspecified() {
                    0
                } else {
                    u32::from_be(zone)
                };
                SocketAddr::V6(SocketAddrV6::new(ip, port(p), 0, zone))
            };
            return Ok(rows::<MIB_TCP6ROW_OWNER_PID>(
                &buf,
                std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            )?
            .iter()
            .map(|r| Socket {
                pid: r.dwOwningPid,
                state: r.dwState,
                local: addr(r.ucLocalAddr, r.dwLocalPort, r.dwLocalScopeId),
                peer: addr(r.ucRemoteAddr, r.dwRemotePort, r.dwRemoteScopeId),
            })
            .collect());
        }
        let addr = |ip: u32, p| SocketAddr::new(Ipv4Addr::from(ip.to_ne_bytes()).into(), port(p));
        return Ok(rows::<MIB_TCPROW_OWNER_PID>(
            &buf,
            std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table),
        )?
        .iter()
        .map(|r| Socket {
            pid: r.dwOwningPid,
            state: r.dwState,
            local: addr(r.dwLocalAddr, r.dwLocalPort),
            peer: addr(r.dwRemoteAddr, r.dwRemotePort),
        })
        .collect());
    }
    Err(io::Error::other("TCP table changed too frequently"))
}

pub(super) fn pin(pid: u32) -> Option<OwnedHandle> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
    (!h.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(h) })
}

pub(super) fn alive(handle: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn local_disk(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    if parts.next() != Some(Component::RootDir) {
        return None;
    }
    let drive = [u16::from(letter), 58, 92, 0];
    // Removable, fixed and RAM disk. Never resolve remote drive mappings or UNC paths.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 6) {
        return None;
    }
    let mut out = PathBuf::from(format!("{}:\\", char::from(letter.to_ascii_uppercase())));
    for part in parts {
        let Component::Normal(name) = part else {
            return None;
        };
        out.push(name);
    }
    Some(out)
}

struct Scope {
    root: PathBuf,
    nested: Vec<PathBuf>,
}

impl Scope {
    fn new(store: &Store, root: &Path) -> io::Result<Self> {
        let root =
            local_disk(root).ok_or_else(|| io::Error::other("Choose a local Windows worktree"))?;
        for parent in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if fs::symlink_metadata(parent)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::other(
                    "Choose a worktree on a direct local directory path",
                ));
            }
        }
        let nested = store
            .list()?
            .into_iter()
            .filter_map(|p| local_disk(&p.path))
            .filter(|p| p != &root && p.starts_with(&root))
            .collect();
        Ok(Self { root, nested })
    }

    fn cwd(&self, path: &Path) -> Option<PathBuf> {
        let local = local_disk(path)?;
        let suffix = local.strip_prefix(&self.root).ok()?;
        let mut path = self.root.clone();
        for name in suffix.components() {
            path.push(name);
            if name.as_os_str().eq_ignore_ascii_case(".git")
                || self.nested.contains(&path)
                || fs::symlink_metadata(&path).ok()?.file_attributes()
                    & FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
                || !matches!(fs::symlink_metadata(path.join(".git")),Err(e) if e.kind()==io::ErrorKind::NotFound)
            {
                return None;
            }
        }
        let path = canonical_path(&path).ok()?;
        (path.starts_with(&self.root) && !self.nested.iter().any(|n| path.starts_with(n)))
            .then_some(path)
    }
}

fn owned_by(system: &System, pid: Pid, owner: &Uid) -> bool {
    system.process(pid).and_then(|p| p.user_id()) == Some(owner)
}

fn read_owners(system: &mut System, pids: &[Pid]) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(pids),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_user(UpdateKind::Always),
    );
}

fn read_cwds(system: &mut System, pids: &[Pid]) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(pids),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cwd(UpdateKind::Always),
    );
}

struct Snapshot {
    scope: Scope,
    owner: Uid,
    handles: BTreeMap<u32, OwnedHandle>,
    rows: BTreeSet<Listener>,
}

fn snapshot(store: &Store, root: &Path, wanted: Option<(u32, u16)>) -> io::Result<Snapshot> {
    let scope = Scope::new(store, root)?;
    let mut records = sockets(false, TCP_TABLE_OWNER_PID_LISTENER)?;
    records.extend(sockets(true, TCP_TABLE_OWNER_PID_LISTENER)?);
    records.retain(|s| {
        s.pid != 0
            && s.state == MIB_TCP_STATE_LISTEN as u32
            && wanted.is_none_or(|p| p == (s.pid, s.local.port()))
    });
    let pids: BTreeSet<_> = records.iter().map(|s| s.pid).collect();
    if pids.len() > 4096 {
        return Err(io::Error::other("Too many listener processes"));
    }
    let mut handles: BTreeMap<_, _> = pids
        .into_iter()
        .filter_map(|p| Some((p, pin(p)?)))
        .collect();
    let mut ids: Vec<_> = handles.keys().copied().map(Pid::from_u32).collect();
    let current = Pid::from_u32(std::process::id());
    ids.push(current);
    let mut system = System::new().map_err(io::Error::other)?;
    read_owners(&mut system, &ids);
    let owner = system
        .process(current)
        .and_then(|p| p.user_id())
        .ok_or_else(|| io::Error::other("Cannot verify current Windows user"))?
        .clone();
    handles.retain(|pid, h| alive(h) && owned_by(&system, Pid::from_u32(*pid), &owner));
    ids = handles.keys().copied().map(Pid::from_u32).collect();
    read_cwds(&mut system, &ids);
    let directories: BTreeMap<_, _> = ids
        .iter()
        .filter_map(|id| {
            let cwd = scope.cwd(system.process(*id)?.cwd()?)?;
            Some((id.as_u32(), cwd))
        })
        .collect();
    let rows: BTreeSet<_> = records
        .iter()
        .filter_map(|s| {
            let h = handles.get(&s.pid)?;
            let dir = directories.get(&s.pid)?;
            alive(h).then(|| Listener {
                pid: s.pid,
                port: s.local.port(),
                address: match s.local {
                    SocketAddr::V6(a) if a.scope_id() != 0 => {
                        format!("{}%{}", a.ip(), a.scope_id())
                    }
                    a => a.ip().to_string(),
                },
                cwd: dir.clone(),
            })
        })
        .collect();
    Ok(Snapshot {
        rows,
        handles,
        owner,
        scope,
    })
}

pub(super) fn list(
    store: &Store,
    root: &Path,
    wanted: Option<(u32, u16)>,
) -> io::Result<BTreeSet<Listener>> {
    Ok(snapshot(store, root, wanted)?.rows)
}

pub fn check(
    store: &Store,
    root: &Path,
    pid: u32,
    port: u16,
    revalidate: impl FnOnce(&Path) -> io::Result<PathBuf>,
) -> io::Result<(SocketAddr, Vec<u8>)> {
    let Snapshot {
        rows,
        handles,
        owner,
        scope,
    } = snapshot(store, root, Some((pid, port)))?;
    let handle = handles
        .get(&pid)
        .ok_or_else(|| io::Error::other("No matching worktree listener"))?;
    let ips: BTreeSet<_> = rows
        .iter()
        .filter(|r| r.pid == pid && r.port == port)
        .filter_map(|r| match r.address.parse::<IpAddr>().ok()? {
            IpAddr::V4(ip) if ip.is_unspecified() => Some(Ipv4Addr::LOCALHOST.into()),
            IpAddr::V6(ip) if ip.is_unspecified() => Some(Ipv6Addr::LOCALHOST.into()),
            ip if ip.is_loopback() => Some(ip),
            _ => None,
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (addr, line) = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            for ip in ips {
                let addr = SocketAddr::new(ip, port);
                let Ok(socket) = tokio::net::TcpStream::connect(addr).await else {
                    continue;
                };
                let local = socket.local_addr()?;
                if !local.ip().is_loopback() {
                    continue;
                }
                let peer = SocketAddr::new(local.ip(), local.port());
                // A completed connect can precede publication of the server-side accepted
                // socket and its owning PID. Keep the idle socket pinned while the table catches up.
                let mut confirmed = false;
                for _ in 0..32 {
                    if !alive(handle) {
                        break;
                    }
                    confirmed = owns_connection(pid, addr, peer)?;
                    if confirmed {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                if !confirmed {
                    continue;
                }
                let mut fresh = System::new().map_err(io::Error::other)?;
                let id = Pid::from_u32(pid);
                read_owners(&mut fresh, &[id]);
                if !alive(handle) || !owned_by(&fresh, id, &owner) {
                    return Err(io::Error::other("Listener process owner changed"));
                }
                read_cwds(&mut fresh, &[id]);
                let active = Scope::new(store, &revalidate(&scope.root)?)?;
                let dir = fresh
                    .process(Pid::from_u32(pid))
                    .and_then(|p| p.cwd())
                    .and_then(|p| active.cwd(p));
                if !alive(handle) || dir.is_none() {
                    return Err(io::Error::other("Listener process left this worktree"));
                }
                return Ok((addr, http_status_line(socket, addr).await?));
            }
            Err(io::Error::other(
                "Cannot verify a loopback connection to this worktree listener",
            ))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Loopback HTTP probe timed out"))?
    })?;
    Ok((addr, line))
}

pub(super) fn owns_connection(pid: u32, addr: SocketAddr, peer: SocketAddr) -> io::Result<bool> {
    Ok(sockets(addr.is_ipv6(), TCP_TABLE_OWNER_PID_CONNECTIONS)?
        .iter()
        .any(|s| {
            s.pid == pid
                && s.state == MIB_TCP_STATE_ESTAB as u32
                && s.local == addr
                && s.peer == peer
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_missing_or_different_process_owner_is_not_eligible_for_cwd() {
        let current = Pid::from_u32(std::process::id());
        let mut system = System::new().unwrap();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[current]),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_user(UpdateKind::Always),
        );
        let owner = system.process(current).unwrap().user_id().unwrap();
        let other = "S-1-5-21-151515151-252525252-353535353-42422"
            .parse::<Uid>()
            .unwrap();
        assert!(owned_by(&system, current, owner));
        assert!(!owned_by(&system, current, &other));
        assert!(!owned_by(&system, Pid::from_u32(0), owner));
    }

    #[test]
    fn tcp_rows_reject_a_truncated_buffer() {
        assert!(rows::<MIB_TCPROW_OWNER_PID>(&[1], 4).is_err());
        assert!(rows::<MIB_TCPROW_OWNER_PID>(&[0], 8).is_err());
        assert!(rows::<MIB_TCPROW_OWNER_PID>(&[0], 4).unwrap().is_empty());
    }
}
