use super::*;

#[cfg(target_os = "linux")]
pub(super) fn read(pid: u32) -> io::Result<Raw> {
    let bytes = fs::read(format!("/proc/{pid}/stat"))?;
    let end = bytes
        .iter()
        .rposition(|b| *b == b')')
        .ok_or_else(invalid_sample)?;
    let fields: Vec<_> = std::str::from_utf8(&bytes[end + 1..])
        .map_err(|_| invalid_sample())?
        .split_ascii_whitespace()
        .collect();
    let val = |n: usize| {
        fields
            .get(n)
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(invalid_sample)
    };
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let pages = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if hz <= 0 || pages <= 0 {
        return Err(invalid_sample());
    }
    Ok(Raw {
        at: Instant::now(),
        parent: Some(val(1)?.try_into().map_err(|_| invalid_sample())?),
        group: val(2)?.try_into().map_err(|_| invalid_sample())?,
        born: val(19)?,
        cpu_ns: ((u128::from(val(11)?) + u128::from(val(12)?)) * 1_000_000_000 / hz as u128)
            .try_into()
            .map_err(|_| invalid_sample())?,
        memory: val(21)?.saturating_mul(pages as u64),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn read(pid: u32) -> io::Result<Raw> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskallinfo>::uninit();
    let len = std::mem::size_of_val(&info) as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    };
    if n != len {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    // libproc supplies kernel ticks. Rosetta's user-space Mach clock has a different scale.
    static HZ: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let hz = HZ
        .get_or_init(|| {
            let mut value = 0u64;
            let mut len = std::mem::size_of_val(&value);
            let rc = unsafe {
                libc::sysctlbyname(
                    c"hw.tbfrequency".as_ptr(),
                    (&raw mut value).cast(),
                    &mut len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            (rc == 0 && len == std::mem::size_of_val(&value) && value > 0).then_some(value)
        })
        .ok_or_else(invalid_sample)?;
    let ticks = u128::from(info.ptinfo.pti_total_user) + u128::from(info.ptinfo.pti_total_system);
    Ok(Raw {
        at: Instant::now(),
        parent: Some(info.pbsd.pbi_ppid),
        group: info.pbsd.pbi_pgid,
        born: info
            .pbsd
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbsd.pbi_start_tvusec),
        cpu_ns: (ticks * 1_000_000_000 / u128::from(hz))
            .try_into()
            .map_err(|_| invalid_sample())?,
        memory: info.ptinfo.pti_resident_size,
    })
}

#[cfg(windows)]
pub(super) fn read(pid: u32) -> io::Result<Raw> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
            },
        },
    };
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    let h = unsafe { OwnedHandle::from_raw_handle(h) };
    let (mut born, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    let len = std::mem::size_of_val(&mem) as u32;
    mem.cb = len;
    let ok = unsafe {
        GetProcessTimes(
            h.as_raw_handle(),
            &mut born,
            &mut exited,
            &mut kernel,
            &mut user,
        ) != 0
            && K32GetProcessMemoryInfo(h.as_raw_handle(), &mut mem, len) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Ok(Raw {
        at: Instant::now(),
        parent: None,
        born: ticks(born),
        cpu_ns: ticks(kernel)
            .saturating_add(ticks(user))
            .saturating_mul(100),
        memory: mem.WorkingSetSize as u64,
    })
}
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(super) fn read(_: u32) -> io::Result<Raw> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Process resource sampling unavailable",
    ))
}

/// The file a process runs.
// shortcut: not on Windows, where nothing asks yet; use QueryFullProcessImageNameW there.
#[cfg(target_os = "linux")]
pub(super) fn executable(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(target_os = "macos")]
pub(super) fn executable(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as said, and only what was written of it is read.
    let n = unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    let path = path.get(..usize::try_from(n).ok()?)?;
    (!path.is_empty()).then(|| std::ffi::OsStr::from_bytes(path).into())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn executable(_: u32) -> Option<PathBuf> {
    None
}
