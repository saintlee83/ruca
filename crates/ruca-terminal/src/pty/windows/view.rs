//! A detached terminal worker briefly joins only its own ConPTY to inspect
//! the input mode. Never join a different console or read any input.
use super::{super::Reader, Process};
use std::{
    ffi::OsString,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{Arc, Mutex},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INVALID_PARAMETER, GENERIC_READ, GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::{
        Console::{
            AttachConsole, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
            FreeConsole, GetConsoleMode, GetConsoleProcessList,
        },
        Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

fn alive(process: &OwnedHandle) -> bool {
    // SAFETY: borrowed process handle, zero timeout.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

pub(in crate::pty) fn ended(pid: i32) -> bool {
    // SAFETY: only a process we had just seen in this console is queried.
    // Failure to query a living program is no evidence that it has ended.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid as u32);
        if handle.is_null() {
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0
    }
}

fn process_name(pid: u32) -> Option<OsString> {
    let mut name = vec![0u16; 32768];
    let mut length = name.len() as u32;
    // SAFETY: successful OpenProcess returns a new handle. The image name is
    // limited to the buffer and the returned length excludes the terminator.
    unsafe {
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if raw.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        if !alive(&handle)
            || QueryFullProcessImageNameW(
                handle.as_raw_handle(),
                PROCESS_NAME_WIN32,
                name.as_mut_ptr(),
                &mut length,
            ) == 0
        {
            return None;
        }
    }
    let full = OsString::from_wide(&name[..length as usize]);
    Path::new(&full).file_stem().map(Into::into)
}

fn shell(pid: u32) -> Option<bool> {
    let name = process_name(pid)?;
    Some(
        [
            "cmd",
            "powershell",
            "pwsh",
            "wsl",
            "bash",
            "zsh",
            "sh",
            "dash",
            "fish",
            "nu",
            "xonsh",
            "elvish",
            "tcc",
            "conhost",
            "OpenConsole",
        ]
        .into_iter()
        .any(|s| name.eq_ignore_ascii_case(s)),
    )
}

struct Joined;
impl Drop for Joined {
    fn drop(&mut self) {
        // SAFETY: only constructed after our own successful AttachConsole.
        unsafe {
            FreeConsole();
        }
    }
}

fn raw_reader(root: u32, own_shell: bool) -> Option<i32> {
    // Console attachment belongs to the process. On a process with a
    // preexisting console AttachConsole fails and no handles are changed.
    static LOOK: Mutex<()> = Mutex::new(());
    let _look = LOOK.lock().ok()?;
    let mut mode = 0;
    // Only the worker, the launched program, and at most one client of that
    // shell may be present. Never guess between several running clients.
    let mut ids = [0u32; 3];
    // SAFETY: the launched program's handle keeps its pid allocated. All
    // pointers have the lengths supplied, and CONIN$ is opened for its mode
    // only and closed before detachment.
    let _joined = unsafe {
        if AttachConsole(root) == 0 {
            return None;
        }
        Joined
    };
    let count = unsafe {
        let input = CreateFileW(
            windows_sys::w!("CONIN$"),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if input == INVALID_HANDLE_VALUE {
            return None;
        }
        let input = OwnedHandle::from_raw_handle(input);
        if GetConsoleMode(input.as_raw_handle(), &mut mode) == 0 {
            return None;
        }
        GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32)
    };
    let clients = ids.get(..count as usize)?;
    let worker = std::process::id();
    let raw = mode & (ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_VIRTUAL_TERMINAL_INPUT)
        == ENABLE_VIRTUAL_TERMINAL_INPUT;
    super::super::console_reader(clients, worker, root, own_shell, raw, shell)
}

/// The process id of the single active raw VT client, never the user's shell.
pub(in crate::pty) fn reader(child: &Process, own_shell: bool) -> Reader {
    let root = child.process_id();
    let handle = child.0.try_clone().ok();
    Arc::new(move || {
        let handle = handle.as_ref()?;
        if !alive(handle) {
            return None;
        }
        let pid = raw_reader(root?, own_shell)?;
        alive(handle).then_some(pid)
    })
}
