//! Requests to the desktop window of a profile. They wait as files in a folder only this
//! user can open. The window removes a request before it carries it out, so it happens at
//! most once, and leaves a reply under the same name.

pub mod browser;

use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// How long a launch or a command waits for the running window. A restarted window also waits
/// this long for the one it replaces to save and leave.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// Private to this user, so no other account can hold the lock or leave a request.
pub const REQUESTS: &str = "desktop-launches";
const LOCK: &str = "lock";
/// Room for the 1 MiB of input a terminal takes, and its escapes.
const LIMIT: u64 = 2 * 1024 * 1024;
// A window from before these commands reads only `.json`. It leaves them to time out.
const COMMAND: &str = "command";
/// What a window from before a command answers to it.
const OLDER: &str = "Ruca cannot read the request: unknown variant";
const REPLY: &str = "reply";
/// What a later launch leaves, read by the window itself.
pub const LAUNCH: &str = "json";
/// The native window, for the one platform that does not redraw a minimized one.
#[cfg(windows)]
pub const WINDOW: &str = "window";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Command {
    /// Bring a hidden or minimized window back without the focus.
    Show,
    /// Ask the current window for a local decision. The sender holds a
    /// connection-bound permit until the decision or disconnection.
    ReviewBrowser(Box<browser::Proposal>),
    /// Ask the current window to review a one-use mention address.
    ProposeDraft {
        to: Uuid,
        message: String,
    },
    OpenFile {
        worktree: PathBuf,
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        focus: bool,
    },
    OpenDiff {
        worktree: PathBuf,
        path: PathBuf,
        staged: bool,
        focus: bool,
    },
    Send {
        pane: Pane,
        text: String,
        enter: bool,
        interrupt: bool,
    },
    Close {
        pane: Pane,
        /// The whole tab, with every pane of its split.
        tab: bool,
    },
    CloseAll {
        worktree: PathBuf,
    },
    SetPaneTitle {
        pane: Pane,
        title: String,
    },
    /// Start a program, or the user's shell without one, in a tab behind the one in use.
    Create {
        worktree: PathBuf,
        title: Option<String>,
        argv: Vec<OsString>,
    },
    /// Open a new pane in the same tab as this terminal without taking focus.
    Split {
        worktree: PathBuf,
        terminal: Uuid,
        down: bool,
        title: Option<String>,
        argv: Vec<OsString>,
    },
    /// Select a specific terminal by its stable ID.
    Switch {
        worktree: PathBuf,
        terminal: Uuid,
    },
    /// Tell the terminals in the tabs of a workspace.
    List {
        worktree: PathBuf,
    },
    /// Start a run of an automation that is on, as Run now does.
    RunAutomation {
        id: Uuid,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Pane {
    Terminal(Uuid),
    /// The pane last used in this workspace.
    ActiveIn(PathBuf),
}

/// What was done, in words, and the terminal it was done to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub message: String,
    pub terminal: Option<Uuid>,
    /// For [`Command::List`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<Listed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub id: Uuid,
    /// What its tab is called, if the window knows that before the workspace is opened.
    pub title: Option<String>,
}

pub type Reply = Result<Done, String>;

/// A local draft request carries only short, explicit text. Reject control
/// sequences and payloads that could be mistaken for attachment records.
pub fn check_draft(message: &str) -> io::Result<()> {
    if message.trim().is_empty()
        || message.len() > 8192
        || message
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        || !crate::chat::files::split(message).1.is_empty()
        || !crate::chat::mentions::split(message).1.is_empty()
    {
        return Err(crate::invalid(
            "Use plain message text up to 8 KiB, without control characters or Ruca attachments.",
        ));
    }
    Ok(())
}

/// The profile's request folder and the lock its window holds, made when missing.
pub fn prepare(profile: &Path) -> io::Result<(PathBuf, fs::File)> {
    // Creates the profile and refuses one that another account could change.
    crate::Store::at(profile)?;
    let requests = crate::owner_directory(&profile.join(REQUESTS))?;
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(requests.join(LOCK))?;
    Ok((requests, lock))
}

/// Whether a window has the profile.
pub fn running(profile: &Path) -> io::Result<bool> {
    // Shared, so that two commands looking at once do not take each other for the window.
    match prepare(profile)?.1.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Have the running window carry out `command`, and wait for its reply. The window has `limit`
/// to accept the command and as long again to reply.
pub fn ask(profile: &Path, command: &Command, limit: Duration) -> io::Result<Done> {
    if !running(profile)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Ruca is not running with this profile. Start it with `ruca open` and try again.",
        ));
    }
    let bytes = serde_json::to_vec(command)?;
    if bytes.len() as u64 > LIMIT {
        return Err(crate::invalid("The request to Ruca is too long."));
    }
    let requests = crate::owner_directory(&profile.join(REQUESTS))?;
    let id = Uuid::new_v4();
    let request = requests.join(format!("{id}.{COMMAND}"));
    let reply = requests.join(format!("{id}.{REPLY}"));
    write(&requests, &request, &bytes)?;
    #[cfg(windows)]
    restore_minimized(&requests, false);
    let mut until = Instant::now() + limit;
    let mut accepted = false;
    loop {
        match read(&reply) {
            Ok(bytes) => {
                let _ = fs::remove_file(&reply);
                return serde_json::from_slice::<Reply>(&bytes)?.map_err(|why| {
                    io::Error::other(if why.starts_with(OLDER) {
                        "The window of Ruca that is open is older than this command, so nothing \
                         was done. Restart Ruca and try again."
                            .to_owned()
                    } else {
                        why
                    })
                });
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if Instant::now() >= until {
            if accepted {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Ruca accepted the request but did not say how it ended. \
                     Look at the window or `ruca terminal list` before you try again.",
                ));
            }
            match fs::remove_file(&request) {
                Ok(()) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Ruca is running with this profile but did not answer, so nothing was \
                         done. Restart it if it is older than this command or does not respond.",
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    accepted = true;
                    until += limit;
                }
                Err(e) => return Err(e),
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a command or a later launch waits. Cheap enough to ask several times a second.
pub fn waiting(requests: &Path) -> bool {
    let mut entries = fs::read_dir(requests).into_iter().flatten().flatten();
    entries.any(|entry| {
        let name = PathBuf::from(entry.file_name());
        name.extension()
            .is_some_and(|e| e == COMMAND || e == LAUNCH)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    })
}

/// Take the oldest waiting command, for the window to carry out and [`answer`].
pub fn accept(requests: &Path) -> Option<(Uuid, io::Result<Command>)> {
    let mut waiting = Vec::new();
    for entry in fs::read_dir(requests).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        let Some(kind) = path.extension().filter(|_| meta.is_file()) else {
            continue;
        };
        let Ok(at) = meta.modified() else { continue };
        // Whoever left the command, or waited for the reply, was killed.
        let abandoned = at.elapsed().is_ok_and(|age| age > 2 * ANSWER_LIMIT);
        if kind == COMMAND && !abandoned {
            waiting.push((at, path));
        } else if abandoned && (kind == COMMAND || kind == REPLY) {
            let _ = fs::remove_file(&path);
        }
    }
    waiting.sort();
    waiting.into_iter().find_map(|(_, path)| {
        let command =
            read(&path).and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from));
        // Whoever removes it decides: a command that gave up has reported an error.
        fs::remove_file(&path).ok()?;
        let id = path.file_stem()?.to_str()?.parse().ok()?;
        Some((id, command))
    })
}

pub fn answer(requests: &Path, id: Uuid, reply: &Reply) -> io::Result<()> {
    let path = requests.join(format!("{id}.{REPLY}"));
    write(requests, &path, &serde_json::to_vec(reply)?)
}

fn write(requests: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut partial = tempfile::NamedTempFile::new_in(requests)?;
    partial.write_all(bytes)?;
    partial.persist_noclobber(path)?;
    Ok(())
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

/// A minimized window gets no redraw on Windows, so it would never see the request.
#[cfg(windows)]
pub fn restore_minimized(requests: &Path, focus: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SW_SHOWNOACTIVATE, ShowWindowAsync,
    };
    let Some(window) = fs::read_to_string(requests.join(WINDOW))
        .ok()
        .and_then(|text| text.parse::<isize>().ok())
    else {
        return;
    };
    let window = window as windows_sys::Win32::Foundation::HWND;
    let how = if focus { SW_RESTORE } else { SW_SHOWNOACTIVATE };
    // SAFETY: both calls accept any value and fail on one that is not a window.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, how);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    const SHORT: Duration = Duration::from_millis(300);

    /// The test plays the window: it holds the lock.
    fn owned(root: &Path) -> io::Result<(PathBuf, PathBuf, fs::File)> {
        let profile = root.join("profile");
        let (requests, lock) = prepare(&profile)?;
        lock.lock()?;
        Ok((profile, requests, lock))
    }

    fn files(requests: &Path) -> usize {
        // Without the lock.
        fs::read_dir(requests).unwrap().count() - 1
    }

    #[test]
    fn a_command_is_answered_once_and_leaves_nothing_behind() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (profile, requests, _lock) = owned(root.path())?;
        for reply in [
            Ok(Done {
                message: "Done.".into(),
                terminal: Some(Uuid::nil()),
                ..Default::default()
            }),
            Err("It is busy.".to_owned()),
        ] {
            let asked = profile.clone();
            assert!(!waiting(&requests), "the lock is no request");
            let caller = thread::spawn(move || ask(&asked, &Command::Show, ANSWER_LIMIT));
            while !waiting(&requests) {
                thread::sleep(Duration::from_millis(5));
            }
            let (id, command) = loop {
                if let Some(taken) = accept(&requests) {
                    break taken;
                }
                thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(command?, Command::Show);
            assert!(accept(&requests).is_none(), "taken twice");
            answer(&requests, id, &reply)?;
            assert!(!waiting(&requests), "a reply is for the sender");
            let heard = caller.join().unwrap().map_err(|e| e.to_string());
            assert_eq!(heard, reply);
            assert_eq!(files(&requests), 0);
        }
        Ok(())
    }

    #[test]
    fn a_window_from_before_a_command_is_named_as_that() -> io::Result<()> {
        /// What windows knew before `create`.
        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum Before {
            Show,
        }
        let root = tempfile::tempdir()?;
        let (profile, requests, _lock) = owned(root.path())?;
        let create = Command::Create {
            worktree: "/a".into(),
            title: None,
            argv: vec!["npm".into()],
        };
        let old = serde_json::from_slice::<Before>(&serde_json::to_vec(&create)?).unwrap_err();
        assert!(
            serde_json::from_str::<Before>("\"show\"").is_ok_and(|b| matches!(b, Before::Show))
        );
        let caller = thread::spawn(move || ask(&profile, &create, ANSWER_LIMIT));
        let (id, _) = loop {
            if let Some(taken) = accept(&requests) {
                break taken;
            }
            thread::sleep(Duration::from_millis(5));
        };
        let reply = Err(format!("Ruca cannot read the request: {old}"));
        answer(&requests, id, &reply)?;
        let heard = caller.join().unwrap().unwrap_err().to_string();
        assert!(heard.contains("older than this command"), "{heard}");
        Ok(())
    }

    #[test]
    fn a_missing_silent_or_vanished_window_is_told_apart() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (profile, requests, lock) = owned(root.path())?;
        let silent = ask(&profile, &Command::Show, SHORT).unwrap_err();
        assert!(silent.to_string().contains("nothing was done"), "{silent}");
        assert_eq!(files(&requests), 0, "a late window must not act on it");
        // Accepted, and then the window went away.
        let asked = profile.clone();
        let caller = thread::spawn(move || ask(&asked, &Command::Show, SHORT));
        while accept(&requests).is_none() {
            thread::sleep(Duration::from_millis(5));
        }
        let unknown = caller.join().unwrap().unwrap_err();
        assert!(unknown.to_string().contains("before you try"), "{unknown}");
        // Not `drop`: a program that another test is starting shares the lock until it runs.
        lock.unlock()?;
        let missing = ask(&profile, &Command::Show, SHORT).unwrap_err();
        assert!(missing.to_string().contains("not running"), "{missing}");
        assert_eq!(files(&requests), 0);
        Ok(())
    }

    #[test]
    fn unknown_oversized_and_abandoned_commands_are_not_carried_out() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (profile, requests, _lock) = owned(root.path())?;
        let huge = format!("\"show\"{}", " ".repeat(LIMIT as usize));
        for bad in [
            "",
            "\"run\"",
            r#"{"closeAll":{"worktree":"/a","force":true}}"#,
            r#"{"close":{"pane":{"terminal":"one"},"tab":false}}"#,
            &huge,
        ] {
            fs::write(requests.join(format!("{}.{COMMAND}", Uuid::new_v4())), bad)?;
            let (_, command) = accept(&requests).expect("it is taken, to say why not");
            assert!(command.is_err(), "{bad:.60}");
        }
        fs::write(requests.join(format!("name.{COMMAND}")), "\"show\"")?;
        assert!(accept(&requests).is_none());
        for kind in [COMMAND, REPLY] {
            let old = requests.join(format!("{}.{kind}", Uuid::new_v4()));
            fs::write(&old, "\"show\"")?;
            fs::File::options()
                .write(true)
                .open(&old)?
                .set_modified(std::time::SystemTime::now() - 3 * ANSWER_LIMIT)?;
        }
        assert!(accept(&requests).is_none());
        assert_eq!(files(&requests), 0);
        let long = Command::SetPaneTitle {
            pane: Pane::Terminal(Uuid::nil()),
            title: "x".repeat(LIMIT as usize),
        };
        assert!(ask(&profile, &long, SHORT).is_err());
        assert_eq!(files(&requests), 0);
        Ok(())
    }
}
