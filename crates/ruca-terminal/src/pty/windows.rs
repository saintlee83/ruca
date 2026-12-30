//! A detached worker has no parent terminal cursor to inherit. Open the system ConPTY
//! with its standard flags and attach the exact executable selected by the caller.
pub(super) mod view;
use portable_pty::{ExitStatus, PtySize};
use std::{
    ffi::OsStr,
    io::{self, PipeReader, PipeWriter},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    process::Command,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{COORD, HPCON},
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::*,
    },
};

type OpenConsole = unsafe extern "system" fn(
    COORD,
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
    u32,
    *mut HPCON,
) -> i32;
type ResizeConsole = unsafe extern "system" fn(HPCON, COORD) -> i32;
type CloseConsole = unsafe extern "system" fn(HPCON);

pub(super) struct Console {
    handle: HPCON,
    resize: ResizeConsole,
    close: CloseConsole,
}

fn checked(hr: i32) -> io::Result<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("ConPTY HRESULT {hr:#010x}")))
    }
}

fn dimensions(size: PtySize) -> COORD {
    COORD {
        X: size.cols as i16,
        Y: size.rows as i16,
    }
}

impl Console {
    fn open(size: PtySize, input: &PipeReader, output: &PipeWriter) -> io::Result<Self> {
        // Resolve the system API at point of use so older Windows can still run non-PTY commands.
        unsafe {
            let kernel = GetModuleHandleW(windows_sys::w!("kernel32.dll"));
            let missing = || {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Windows ConPTY requires Windows 10 version 1809 or newer",
                )
            };
            let open: OpenConsole = std::mem::transmute(
                GetProcAddress(kernel, windows_sys::s!("CreatePseudoConsole"))
                    .ok_or_else(missing)?,
            );
            let resize: ResizeConsole = std::mem::transmute(
                GetProcAddress(kernel, windows_sys::s!("ResizePseudoConsole"))
                    .ok_or_else(missing)?,
            );
            let close: CloseConsole = std::mem::transmute(
                GetProcAddress(kernel, windows_sys::s!("ClosePseudoConsole"))
                    .ok_or_else(missing)?,
            );
            let mut handle = 0;
            checked(open(
                dimensions(size),
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut handle,
            ))?;
            Ok(Self {
                handle,
                resize,
                close,
            })
        }
    }

    pub(super) fn resize(&self, size: PtySize) -> io::Result<()> {
        checked(unsafe { (self.resize)(self.handle, dimensions(size)) })
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle) };
    }
}

pub(super) struct Process(OwnedHandle);
impl Process {
    pub(super) fn process_id(&self) -> Option<u32> {
        let pid = unsafe { GetProcessId(self.0.as_raw_handle()) };
        (pid != 0).then_some(pid)
    }
    fn status(&self, timeout: u32) -> io::Result<Option<ExitStatus>> {
        let handle = self.0.as_raw_handle();
        match unsafe { WaitForSingleObject(handle, timeout) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(ExitStatus::with_exit_code(code)))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.status(0)
    }
    pub(super) fn wait(&self) -> io::Result<Option<ExitStatus>> {
        self.status(INFINITE)
    }
    pub(super) fn kill(&self) -> io::Result<()> {
        if unsafe { TerminateProcess(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

// Quote each UTF-16 argument using the Windows C runtime rules. No command interpreter runs.
fn push_arg(line: &mut Vec<u16>, value: &OsStr) -> io::Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    if value.encode_wide().any(|c| c == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL in terminal argument",
        ));
    }
    if !value.is_empty()
        && !value
            .encode_wide()
            .any(|c| matches!(c, 9..=13 | 32 | QUOTE))
    {
        line.extend(value.encode_wide());
        return Ok(());
    }
    line.push(QUOTE);
    let mut slashes = 0;
    for c in value.encode_wide() {
        match c {
            SLASH => {
                slashes += 1;
                continue;
            }
            QUOTE => line.extend(std::iter::repeat_n(SLASH, slashes + 1)),
            _ => (),
        }
        line.extend(std::iter::repeat_n(SLASH, slashes));
        slashes = 0;
        line.push(c);
    }
    line.extend(std::iter::repeat_n(SLASH, slashes * 2));
    line.push(QUOTE);
    Ok(())
}

pub(super) fn open(
    command: &Command,
    size: PtySize,
) -> io::Result<(Console, Process, PipeReader, PipeWriter)> {
    let name = Path::new(command.get_program());
    let program = if name.is_absolute() {
        name.to_owned()
    } else {
        which::which(name)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "Terminal executable not found"))?
    };
    if program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a native terminal executable",
        ));
    }
    let mut line = Vec::new();
    push_arg(&mut line, program.as_os_str())?;
    for arg in command.get_args() {
        line.push(b' ' as u16);
        push_arg(&mut line, arg)?;
    }
    line.push(0);
    let wide = |value: &OsStr| value.encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let program = wide(program.as_os_str());
    let cwd = wide(
        command
            .get_current_dir()
            .expect("foreground_command specifies cwd")
            .as_os_str(),
    );

    let mut env: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| {
            !name.eq_ignore_ascii_case("TERM") && !name.eq_ignore_ascii_case("COLORTERM")
        })
        .collect();
    env.extend([
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
    ]);
    env.sort_by_cached_key(|(name, _)| name.to_ascii_uppercase());
    let mut block = Vec::new();
    for (key, value) in env {
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(wide(&value));
    }
    block.push(0);

    let (input, writer) = io::pipe()?;
    let (reader, output) = io::pipe()?;
    let console = Console::open(size, &input, &output)?;
    let mut bytes = 0;
    // The first call returns the allocation size; usize storage satisfies the required alignment.
    unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut bytes) };
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
    let attrs = storage.as_mut_ptr().cast();
    unsafe {
        if InitializeProcThreadAttributeList(attrs, 1, 0, &mut bytes) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        info.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        info.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        info.lpAttributeList = attrs;
        let mut child = PROCESS_INFORMATION::default();
        let ok = UpdateProcThreadAttribute(
            attrs,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.handle as *const _,
            size_of::<HPCON>(),
            ptr::null_mut(),
            ptr::null(),
        ) != 0
            && CreateProcessW(
                program.as_ptr(),
                line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr().cast(),
                cwd.as_ptr(),
                &info.StartupInfo,
                &mut child,
            ) != 0;
        let err = io::Error::last_os_error();
        DeleteProcThreadAttributeList(attrs);
        if !ok {
            return Err(err);
        }
        drop(OwnedHandle::from_raw_handle(child.hThread));
        Ok((
            console,
            Process(OwnedHandle::from_raw_handle(child.hProcess)),
            reader,
            writer,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::PtySession;
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn native_arguments_round_trip_through_windows() {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16;
        }
        let words = [
            r"C:\Program Files\child.exe",
            "",
            "prefix space",
            r#"q"uote"#,
            r#"\\""#,
            "space and trailing\\",
            "한글🚀",
        ];
        let mut line = Vec::new();
        for word in words {
            if !line.is_empty() {
                line.push(b' ' as u16);
            }
            push_arg(&mut line, OsStr::new(word)).unwrap();
        }
        line.push(0);
        unsafe {
            let mut count = 0;
            let result = CommandLineToArgvW(line.as_ptr(), &mut count);
            assert!(!result.is_null());
            let actual: Vec<_> = std::slice::from_raw_parts(result, count as usize)
                .iter()
                .map(|p| {
                    let mut len = 0;
                    while *p.add(len) != 0 {
                        len += 1;
                    }
                    OsString::from_wide(std::slice::from_raw_parts(*p, len))
                })
                .collect();
            windows_sys::Win32::Foundation::LocalFree(result.cast());
            assert_eq!(actual, words.map(OsString::from));
        }
        assert!(push_arg(&mut vec![], OsStr::new("bad\0name")).is_err());
    }

    #[test]
    fn detached_console_captures_the_childs_actual_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let received = bytes.clone();
        let session = PtySession::open_recording(
            dir.path(),
            &[
                cmd.into_os_string(),
                "/D".into(),
                "/C".into(),
                "echo".into(),
                "RUCA-CONSOLE-FIXTURE".into(),
            ],
            move |data| {
                received.lock().unwrap().extend_from_slice(data);
                Ok(())
            },
            || {},
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(12);
        while !bytes
            .lock()
            .unwrap()
            .windows(20)
            .any(|w| w == b"RUCA-CONSOLE-FIXTURE")
        {
            assert!(Instant::now() < until, "ConPTY produced no fixture output");
            std::thread::sleep(Duration::from_millis(25));
        }
        drop(session);
    }
}
