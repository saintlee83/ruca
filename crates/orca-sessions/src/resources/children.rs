use crate::invalid;
#[cfg(windows)]
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::fs;
use std::io;
const MAX_PROCESSES: usize = 65_536;
type Lookup<'a> = dyn FnMut(u32) -> io::Result<Vec<u32>> + 'a;

#[cfg(target_os = "linux")]
pub(crate) fn with_children<T>(visit: impl FnOnce(&mut Lookup) -> io::Result<T>) -> io::Result<T> {
    visit(&mut |pid| {
        let tasks = match fs::read_dir(format!("/proc/{pid}/task")) {
            Ok(tasks) => tasks,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut children = Vec::new();
        for task in tasks {
            let text = match fs::read_to_string(task?.path().join("children")) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for word in text.split_whitespace() {
                children.push(
                    word.parse()
                        .map_err(|_| invalid("Invalid scheduler process inventory"))?,
                );
                if children.len() > MAX_PROCESSES {
                    return Err(invalid("Scheduler child list exceeds its limit"));
                }
            }
        }
        Ok(children)
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn with_children<T>(visit: impl FnOnce(&mut Lookup) -> io::Result<T>) -> io::Result<T> {
    visit(&mut |pid| {
        let mut ids = vec![0u32; 32];
        loop {
            // libproc takes bytes for capacity and returns a count of PIDs. Retry a full buffer.
            let capacity = std::mem::size_of_val(ids.as_slice());
            let n = unsafe {
                libc::proc_listchildpids(pid as i32, ids.as_mut_ptr().cast(), capacity as i32)
            };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            if (n as usize) < ids.len() {
                ids.truncate(n as usize);
                return Ok(ids);
            }
            if ids.len() >= MAX_PROCESSES {
                return Err(invalid("Scheduler child list exceeds its limit"));
            }
            ids.resize(ids.len() * 2, 0);
        }
    })
}

#[cfg(windows)]
pub(crate) fn with_children<T>(visit: impl FnOnce(&mut Lookup) -> io::Result<T>) -> io::Result<T> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
    // Windows supplies one kernel snapshot. Keep only parent/child IDs while it is open.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut entry = unsafe { std::mem::zeroed::<PROCESSENTRY32W>() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    let mut seen = 0;
    while ok != 0 {
        seen += 1;
        if seen > MAX_PROCESSES {
            unsafe { CloseHandle(snapshot) };
            return Err(invalid("Process inventory exceeds its sampling limit"));
        }
        if entry.th32ParentProcessID != entry.th32ProcessID {
            children
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    let error = unsafe { GetLastError() };
    unsafe { CloseHandle(snapshot) };
    if error != ERROR_NO_MORE_FILES {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    visit(&mut |pid| Ok(children.remove(&pid).unwrap_or_default()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn with_children<T>(_: impl FnOnce(&mut Lookup) -> io::Result<T>) -> io::Result<T> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Process inventory unavailable",
    ))
}
