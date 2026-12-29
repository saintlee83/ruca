//! Workspace diagnostics shared by the owner CLI and explicitly authorized runtime clients.
use cap_std::fs::Dir;
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

pub fn search_path() -> io::Result<OsString> {
    absolute(&env::var_os("PATH").unwrap_or_default())
}

/// A PATH without the entries that depend on where a program runs, which may be a repository.
pub fn absolute(path: &OsStr) -> io::Result<OsString> {
    env::join_paths(env::split_paths(path).filter(|dir| dir.is_absolute()))
        .map_err(io::Error::other)
}

pub fn locate(tool: &str, search: &OsStr) -> Option<PathBuf> {
    if search.is_empty() {
        return None;
    }
    which::which_in_global(tool, Some(search)).ok()?.next()
}

/// Volume capacity and space available to this account, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub available: u64,
    pub total: u64,
}

/// The space of the volume with the folder at `path`.
pub fn disk_space_at(path: &Path) -> Option<DiskSpace> {
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority()).ok()?;
    disk_space(&dir, path)
}

pub fn disk_space(dir: &Dir, path: &Path) -> Option<DiskSpace> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let _ = path;
        let stat = rustix::fs::fstatvfs(dir).ok()?;
        Some(DiskSpace {
            available: stat.f_frsize.checked_mul(stat.f_bavail)?,
            total: stat.f_frsize.checked_mul(stat.f_blocks)?,
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let _ = dir;
        let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut available, mut total) = (0, 0);
        // The path is NUL-terminated and both outputs are initialized u64s.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut available,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(DiskSpace { available, total })
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (dir, path);
        None
    }
}

fn disk_check(available: Option<u64>) -> serde_json::Value {
    let gib = 1u64 << 30;
    let Some(bytes) = available else {
        return json!({"id":"disk.free","category":"disk","status":"warn","message":"Available space could not be measured."});
    };
    let status = if bytes < gib {
        "fail"
    } else if bytes < 5 * gib {
        "warn"
    } else {
        "pass"
    };
    json!({"id":"disk.free","category":"disk","status":status,"message":format!("{:.1} GiB available on the workspace volume.",bytes as f64 / gib as f64)})
}

pub struct Report {
    pub checks: Vec<Value>,
    pub available_bytes: Option<u64>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|check| check["status"] != "fail")
    }
}

pub fn inspect(
    dir: &Dir,
    path: &Path,
    mut installed: impl FnMut(&'static str) -> bool,
) -> io::Result<Report> {
    let mut checks = Vec::new();
    for required in crate::manifest_tools::required(dir)? {
        let found = installed(required.command);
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
    let available = disk_space(dir, path).map(|disk| disk.available);
    checks.push(disk_check(available));
    Ok(Report {
        checks,
        available_bytes: available,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_capacity_thresholds_use_bytes_available_to_the_workspace_owner() {
        let gib = 1u64 << 30;
        for (bytes, expected) in [
            (None, "warn"),
            (Some(gib - 1), "fail"),
            (Some(gib), "warn"),
            (Some(5 * gib), "pass"),
        ] {
            assert_eq!(disk_check(bytes)["status"], expected);
        }
    }
}
