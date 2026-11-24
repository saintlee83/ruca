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
    let path = env::var_os("PATH").unwrap_or_default();
    env::join_paths(env::split_paths(&path).filter(|dir| dir.is_absolute()))
        .map_err(io::Error::other)
}

pub fn locate(tool: &str, search: &OsStr) -> Option<PathBuf> {
    if search.is_empty() {
        return None;
    }
    which::which_in_global(tool, Some(search)).ok()?.next()
}

fn free_bytes(dir: &Dir, path: &Path) -> Option<u64> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let _ = path;
        let stat = rustix::fs::fstatvfs(dir).ok()?;
        stat.f_frsize.checked_mul(stat.f_bavail)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let _ = dir;
        let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0;
        // The path is NUL-terminated and the single output points to an initialized u64.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(available)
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
    let available = free_bytes(dir, path);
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
