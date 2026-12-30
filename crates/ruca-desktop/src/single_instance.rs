//! One window per profile. A lock that ends with its process decides which launch owns the
//! profile. A later launch leaves a request in a private folder there, and the owner removes
//! the request to accept it: "come forward", with at most one path or link to open.

use crate::{
    Desktop, Page, cli_requests, egui, navigation::Navigation, open_files::Open, watch::Watch,
};
#[cfg(windows)]
use ruca_sessions::desktop::WINDOW;
use ruca_sessions::desktop::{ANSWER_LIMIT, LAUNCH, prepare};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const REQUEST_LIMIT: u64 = 64 * 1024;
/// How often the folder is looked at for a request.
const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    open: Option<Open>,
}

/// Held by the process that owns the profile's window.
pub(crate) struct Instance {
    _lock: fs::File,
    pub(crate) requests: PathBuf,
    /// The folder holds a request, or may from before this window looked.
    waiting: Arc<AtomicBool>,
    pub(crate) watch: Option<Watch>,
    pub(crate) commands: Box<cli_requests::Requests>,
    opening: VecDeque<Open>,
}

pub(crate) enum Claim {
    Owner(Box<Instance>),
    /// The running window accepted the request.
    HandedOver,
    /// No lock could be tried, so nothing says that another window has the profile.
    Unguarded(io::Error),
}

/// Take ownership of `profile`, or hand `open` to the window that has it. Otherwise opening it
/// is left to the caller. A `background` start leaves that window alone, since a request would
/// bring it forward.
pub(crate) fn claim(
    profile: &Path,
    open: Option<&Open>,
    limit: Duration,
    background: bool,
) -> io::Result<Claim> {
    // Relative to this process's folder, not the running one's.
    let open = match open {
        Some(Open::Path(path)) => Some(Open::Path(std::path::absolute(path)?)),
        other => other.cloned(),
    };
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
                return Ok(Claim::Owner(Box::new(Instance {
                    _lock: lock,
                    requests,
                    waiting: Arc::new(AtomicBool::new(true)),
                    watch: None,
                    commands: Default::default(),
                    opening: VecDeque::new(),
                })));
            }
            Err(fs::TryLockError::WouldBlock) if background => {
                // A command that only looks whether a window runs holds the lock for a moment.
                if ruca_sessions::desktop::running(profile)? || Instant::now() >= until {
                    return Ok(Claim::HandedOver);
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) if sent.is_none() => return Ok(Claim::Unguarded(e)),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
        match &sent {
            None => {
                sent = Some(send(&requests, open.clone())?);
                #[cfg(windows)]
                ruca_sessions::desktop::restore_minimized(&requests, true);
            }
            // Windows refuses to look at one that is just being removed.
            Some(request) if request.try_exists().is_ok_and(|waits| !waits) => {
                return Ok(Claim::HandedOver);
            }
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

fn send(requests: &Path, open: Option<Open>) -> io::Result<PathBuf> {
    let bytes = serde_json::to_vec(&Request { open })?;
    if bytes.len() as u64 > REQUEST_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The path to open is too long.",
        ));
    }
    let mut partial = tempfile::NamedTempFile::new_in(requests)?;
    partial.write_all(&bytes)?;
    let path = requests.join(format!("{}.{LAUNCH}", ruca_sessions::Uuid::new_v4()));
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
    if matches!(&request.open, Some(Open::Path(path)) if !path.is_absolute()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(request)
}

impl Instance {
    /// Leave the window's handle for [`ruca_sessions::desktop::restore_minimized`].
    #[cfg(windows)]
    pub(crate) fn publish_window(&self, window: &impl wry::raw_window_handle::HasWindowHandle) {
        use wry::raw_window_handle::RawWindowHandle;
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let _ = fs::write(self.requests.join(WINDOW), handle.hwnd.to_string());
        }
    }

    /// Wake the window for requests, also while it is idle or hidden. A thread looks at the
    /// folder, as a busy macOS tells of a new file many seconds late and Linux can refuse to
    /// tell at all. The watch stays for a hidden window, whose timers macOS may stretch.
    pub(crate) fn listen(&mut self, ctx: &egui::Context) {
        self.watch = Some(Watch::start(ctx, &self.requests));
        let waiting = Arc::downgrade(&self.waiting);
        let (requests, ctx) = (self.requests.clone(), ctx.clone());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(LOOK_EVERY);
                // The window is gone.
                let Some(waiting) = waiting.upgrade() else {
                    return;
                };
                // Said again until the window took it, so no request is forgotten.
                if ruca_sessions::desktop::waiting(&requests) {
                    waiting.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                }
            }
        });
        self.commands.waiting = true;
        // Requests can already be waiting from before the watch.
        self.accept();
    }

    /// Accept every waiting launch. Returns whether there was one.
    fn accept(&mut self) -> bool {
        let mut asked = false;
        for entry in fs::read_dir(&self.requests).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() || path.extension().is_none_or(|e| e != LAUNCH) {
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
pub(crate) fn bring_forward(ctx: &egui::Context) {
    #[cfg(windows)]
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    #[cfg(target_os = "macos")]
    crate::lifecycle::bring_forward();
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

impl Desktop {
    pub(crate) fn later_launches(&mut self, ctx: &egui::Context) {
        if self.instance.is_none() {
            return;
        }
        let blocked = self.asking() || ctx.memory(|m| m.top_modal_layer().is_some());
        let Some(instance) = &mut self.instance else {
            return;
        };
        // A closing window accepts nothing: the waiting launch takes over when it is gone.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.request_repaint();
            return;
        }
        let told = instance.watch.as_ref().is_some_and(Watch::take);
        let look = instance.waiting.swap(false, Ordering::Relaxed) || told;
        instance.commands.waiting |= look;
        if look && instance.accept() {
            bring_forward(ctx);
        }
        if !blocked
            && self.file_launched.is_none()
            && !self.chat_recovery.covers()
            && let Some(open) = instance.opening.pop_front()
        {
            self.open_launched(ctx, open);
        }
    }

    /// Opens the folder, the file or the link a launch named.
    pub(crate) fn open_launched(&mut self, ctx: &egui::Context, open: Open) {
        match open {
            Open::Link(link) => self.open_bot_link(ctx, link),
            Open::Path(path) if ruca_workspace::reach::answers(&path).is_ok() && path.is_dir() => {
                self.page = Page::Workbench;
                self.next = Some(Navigation::AddProject(path));
            }
            Open::Path(path) => self.open_file(ctx, path),
        }
    }
}

#[cfg(test)]
mod tests;
