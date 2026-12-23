//! One window per profile. A lock that ends with its process decides which launch owns the
//! profile. A later launch leaves a request in a private folder there, and the owner removes
//! the request to accept it: "come forward", with at most one path to open.

use crate::{Desktop, Page, egui, navigation::Navigation, watch::Watch};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long a launch waits for the running window. A restarted window also waits this long for
/// the one it replaces to save and leave.
pub(crate) const ANSWER_LIMIT: Duration = Duration::from_secs(10);
const REQUEST_LIMIT: u64 = 64 * 1024;
const LOCK: &str = "lock";
/// Private to this user, so no other account can hold the lock or leave a request.
const REQUESTS: &str = "desktop-launches";
/// The native window, for the one platform that does not redraw a minimized one.
#[cfg(windows)]
const WINDOW: &str = "window";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    open: Option<PathBuf>,
}

/// Held by the process that owns the profile's window.
pub(crate) struct Instance {
    _lock: fs::File,
    requests: PathBuf,
    watch: Option<Watch>,
    opening: VecDeque<PathBuf>,
}

pub(crate) enum Claim {
    Owner(Instance),
    /// The running window accepted the request.
    HandedOver,
    /// No lock could be tried, so nothing says that another window has the profile.
    Unguarded(io::Error),
}

/// Take ownership of `profile`, or hand `open` to the window that has it. Otherwise opening it
/// is left to the caller.
pub(crate) fn claim(profile: &Path, open: Option<&Path>, limit: Duration) -> io::Result<Claim> {
    // Relative to this process's folder, not the running one's.
    let open = open.map(std::path::absolute).transpose()?;
    let (requests, lock) = match prepare(profile) {
        Ok(ready) => ready,
        Err(e) => return Ok(Claim::Unguarded(e)),
    };
    let until = Instant::now() + limit;
    let mut sent: Option<PathBuf> = None;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                if let Some(request) = &sent {
                    // Missing when the previous owner accepted it as it left.
                    let _ = fs::remove_file(request);
                }
                #[cfg(windows)]
                let _ = fs::remove_file(requests.join(WINDOW));
                return Ok(Claim::Owner(Instance {
                    _lock: lock,
                    requests,
                    watch: None,
                    opening: VecDeque::new(),
                }));
            }
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) if sent.is_none() => return Ok(Claim::Unguarded(e)),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
        match &sent {
            None => {
                sent = Some(send(&requests, open.as_deref())?);
                #[cfg(windows)]
                restore_minimized(&requests);
            }
            Some(request) if !request.try_exists()? => return Ok(Claim::HandedOver),
            Some(request) if Instant::now() >= until => {
                return match fs::remove_file(request) {
                    Ok(()) => Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Ruca is already running with this profile but did not answer. \
                         Quit it, or end its process, and start Ruca again.",
                    )),
                    // Accepted at the last moment.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Claim::HandedOver),
                    Err(e) => Err(e),
                };
            }
            Some(_) => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn prepare(profile: &Path) -> io::Result<(PathBuf, fs::File)> {
    // Creates the profile and refuses one that another account could change.
    ruca_sessions::Store::at(profile)?;
    let requests = ruca_sessions::owner_directory(&profile.join(REQUESTS))?;
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(requests.join(LOCK))?;
    Ok((requests, lock))
}

fn send(requests: &Path, open: Option<&Path>) -> io::Result<PathBuf> {
    let bytes = serde_json::to_vec(&Request {
        open: open.map(Path::to_owned),
    })?;
    if bytes.len() as u64 > REQUEST_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The path to open is too long.",
        ));
    }
    let mut partial = tempfile::NamedTempFile::new_in(requests)?;
    partial.write_all(&bytes)?;
    let path = requests.join(format!("{}.json", ruca_sessions::Uuid::new_v4()));
    partial.persist_noclobber(&path)?;
    Ok(path)
}

fn read(path: &Path) -> io::Result<Request> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(REQUEST_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > REQUEST_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let request: Request = serde_json::from_slice(&bytes)?;
    if request.open.as_ref().is_some_and(|p| !p.is_absolute()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(request)
}

impl Instance {
    /// Leave the window's handle for [`restore_minimized`].
    #[cfg(windows)]
    pub(crate) fn publish_window(&self, window: &impl wry::raw_window_handle::HasWindowHandle) {
        use wry::raw_window_handle::RawWindowHandle;
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let _ = fs::write(self.requests.join(WINDOW), handle.hwnd.to_string());
        }
    }

    /// Wake the window for later launches, also while it is idle or hidden.
    pub(crate) fn listen(&mut self, ctx: &egui::Context) {
        self.watch = Watch::start(ctx, &self.requests).ok();
        // Requests can already be waiting from before the watch.
        self.accept();
    }

    /// Accept every waiting launch. Returns whether there was one.
    fn accept(&mut self) -> bool {
        let mut asked = false;
        for entry in fs::read_dir(&self.requests).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() || path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            // Its launch was killed: a live one would have withdrawn it by now.
            let abandoned = meta
                .modified()
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > 2 * ANSWER_LIMIT));
            let request = read(&path);
            // Whoever removes it decides: a launch that gave up has reported an error.
            if fs::remove_file(&path).is_err() || abandoned {
                continue;
            }
            if let Ok(request) = request {
                asked = true;
                self.opening.extend(request.open);
            }
        }
        asked
    }
}

/// Bring the window to the front, also a minimized or hidden one.
pub(crate) fn raise(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    crate::lifecycle::bring_forward();
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

impl Desktop {
    pub(crate) fn later_launches(&mut self, ctx: &egui::Context) {
        let Some(instance) = &mut self.instance else {
            return;
        };
        // A closing window accepts nothing: the waiting launch takes over when it is gone.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.request_repaint();
            return;
        }
        let look = match &instance.watch {
            Some(watch) => watch.take(),
            None => {
                // The system refused a watch, for example at its inotify limit.
                ctx.request_repaint_after(Duration::from_millis(500));
                true
            }
        };
        if look && instance.accept() {
            raise(ctx);
        }
        if self.next.is_none()
            && self.file_launched.is_none()
            && let Some(path) = instance.opening.pop_front()
        {
            self.open_launched(ctx, path);
        }
    }

    /// Opens the folder or the file a launch named.
    pub(crate) fn open_launched(&mut self, ctx: &egui::Context, path: PathBuf) {
        if path.is_dir() {
            self.page = Page::Workbench;
            self.next = Some(Navigation::AddProject(path));
        } else {
            self.open_file(ctx, path);
        }
    }
}

/// A minimized window gets no redraw on Windows, so it would never see the request.
#[cfg(windows)]
fn restore_minimized(requests: &Path) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, ShowWindowAsync};
    let Some(window) = fs::read_to_string(requests.join(WINDOW))
        .ok()
        .and_then(|text| text.parse::<isize>().ok())
    else {
        return;
    };
    let window = window as windows_sys::Win32::Foundation::HWND;
    // SAFETY: both calls accept any value and fail on one that is not a window.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
    }
}

#[cfg(test)]
mod tests;
