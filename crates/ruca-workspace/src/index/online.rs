//! A Git command of a worker that the window follows: what it says while it runs, and a way to
//! stop it with whatever it started.
use super::remote::Said;
#[cfg(unix)]
use super::stopping::{end, ended};
use crate::redact;
use std::{
    io,
    process::{Command, ExitStatus},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// What one stream of a command said so far.
pub(crate) type Heard = Arc<Mutex<Said>>;

/// How long a command that asks no server runs before it is shown. Most end sooner.
const SHOWN_AFTER: Duration = Duration::from_secs(1);
/// How often what it says is read anew for the window.
const EVERY: Duration = Duration::from_millis(100);

/// When a fetch ends by itself.
#[derive(Clone, Copy)]
pub(super) struct Patience {
    /// After nothing was heard for this long. A server that works says so, and Git counts what comes.
    pub silent: Duration,
    /// After this long in any case.
    pub whole: Option<Duration>,
}

impl Patience {
    /// Why it is over, if it is, for a fetch that `began` then and was `heard` last then.
    fn over(&self, began: Instant, heard: Instant) -> Option<String> {
        let seconds = |limit: Duration| limit.as_secs();
        let why = if heard.elapsed() >= self.silent {
            format!(
                "The server said nothing for {} seconds",
                seconds(self.silent)
            )
        } else {
            let whole = self.whole.filter(|whole| began.elapsed() >= *whole)?;
            format!("The fetch was not done after {} seconds", seconds(whole))
        };
        Some(format!(
            "{why}, so it was ended. Check the network, the proxy if you use one, and the address of the remote, and try again. If there is much to fetch, or Git has something to ask you, run git fetch in a terminal first."
        ))
    }
}

/// A command at work, as it is shown.
#[derive(Clone)]
pub struct Work {
    /// It waits for a server. Else a hook, a signing program or Git itself takes its time.
    pub server: bool,
    /// The end of what it said, without credentials.
    pub said: Arc<str>,
}

impl Work {
    /// Only a process group can be stopped as a whole, and a server also without one.
    pub fn stops(&self) -> bool {
        self.server || cfg!(unix)
    }
}

/// The commands of one task, one after the other.
#[derive(Default)]
pub struct Online {
    work: Mutex<Option<Work>>,
    stopped: AtomicBool,
    /// The window closes: nothing waits for a server any more, and what changes files ends first.
    leaving: AtomicBool,
    /// Git stays in the process group of Ruca, which has the terminal.
    #[cfg_attr(not(unix), allow(dead_code))]
    beside: bool,
    /// A Git did not end as it was asked to, and can have left its locks.
    #[cfg(unix)]
    git_killed: AtomicBool,
    wake: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Online {
    /// One that calls `wake` whenever there is something else to show.
    pub fn waking(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Some(Box::new(wake)),
            ..Self::default()
        }
    }

    /// One for a command of the user: at a terminal Git can ask there, and Ctrl+C reaches it too.
    pub fn of_command() -> Self {
        Self {
            beside: crate::interrupt::at_terminal(),
            ..Self::default()
        }
    }

    fn at_work(&self) -> MutexGuard<'_, Option<Work>> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn work(&self) -> Option<Work> {
        self.at_work().clone()
    }

    fn show(&self, work: Option<Work>) {
        *self.at_work() = work;
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    /// Ends the command at work, and lets no other of the task begin.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// Ends only the waiting for a server.
    pub fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
    }

    /// Whether a transfer is not to go on.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
            || self.leaving.load(Ordering::Relaxed)
            || crate::INTERRUPTED.load(Ordering::Relaxed)
    }

    #[cfg(unix)]
    pub(super) fn git_killed(&self) -> bool {
        self.git_killed.load(Ordering::Relaxed)
    }

    fn halted(&self, server: bool) -> bool {
        if server {
            self.stopped()
        } else {
            cfg!(unix) && self.stopped.load(Ordering::Relaxed)
        }
    }

    /// Waits for the login shell, which the Git that is to follow needs.
    pub(super) fn await_shell(&self) -> io::Result<()> {
        self.shown(|| crate::git::await_shell(|| self.stopped()))
    }

    /// What `read` gives, which asks a server without Git and changes nothing. An error of the kind
    /// `Interrupted` once this is stopped.
    pub(crate) fn ask<T: Send + 'static>(
        &self,
        read: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        self.shown(|| super::remote::reading(self, read))
    }

    /// Shows that a server is waited for during `wait`.
    fn shown<T>(&self, wait: impl FnOnce() -> T) -> T {
        let said = "".into();
        self.show(Some(Work { server: true, said }));
        let done = wait();
        self.show(None);
        done
    }

    /// Runs a `cmd` that asks a server until it ends or is stopped with whatever it started.
    pub(super) fn finish(&self, cmd: Command, said: &Heard) -> io::Result<ExitStatus> {
        let ended = self.run(cmd, std::slice::from_ref(said), true, None);
        #[cfg(test)]
        super::remote::pull_policy_tests::ENDED
            .with_borrow(|then| then.iter().for_each(|then| then()));
        ended
    }

    /// The same for one that works in the checkout alone.
    pub(super) fn local(&self, cmd: Command, said: &[Heard]) -> io::Result<ExitStatus> {
        self.run(cmd, said, false, None)
    }

    /// [`Self::finish`] for a fetch, which also ends once `patience` does: then with an error of the
    /// kind `TimedOut` that says what to do.
    pub(super) fn fetch(
        &self,
        cmd: Command,
        said: &Heard,
        patience: Patience,
    ) -> io::Result<ExitStatus> {
        self.run(cmd, std::slice::from_ref(said), true, Some(patience))
    }

    fn run(
        &self,
        mut cmd: Command,
        said: &[Heard],
        server: bool,
        patience: Option<Patience>,
    ) -> io::Result<ExitStatus> {
        if self.halted(server) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        #[cfg(unix)]
        if !self.beside {
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        }
        let mut child = cmd.spawn()?;
        // It holds an end of each pipe.
        drop(cmd);
        let began = Instant::now();
        let (mut heard, mut looked) = (0, None::<Instant>);
        let mut last = (0, began);
        let result = loop {
            // Not reaped before its group is no longer needed: until then no other can get its number.
            #[cfg(unix)]
            let done = match ended(&child) {
                Ok(true) => Some(child.wait()),
                Ok(false) => None,
                // It cannot be watched, only waited for.
                Err(_) => Some(child.wait()),
            };
            #[cfg(not(unix))]
            let done = child.try_wait().transpose();
            if let Some(done) = done {
                break done;
            }
            let halted = self.halted(server);
            let late = patience.filter(|_| !halted).and_then(|patience| {
                let now = said.iter().map(heard_of).sum();
                if now != last.0 {
                    last = (now, Instant::now());
                }
                patience.over(began, last.1)
            });
            if halted || late.is_some() {
                #[cfg(unix)]
                let gone = if self.beside {
                    crate::provision::end(&mut child).is_ok()
                } else {
                    let end = end(&mut child);
                    self.git_killed.fetch_or(end.git_killed, Ordering::Relaxed);
                    end.gone
                };
                #[cfg(not(unix))]
                let gone = {
                    super::remote::stop(&mut child, super::remote::GRACE);
                    true
                };
                break Err(if let Some(late) = late {
                    io::Error::new(io::ErrorKind::TimedOut, late)
                } else if gone {
                    io::ErrorKind::Interrupted.into()
                } else {
                    io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Something that this command started has not ended yet, for example as it waits for a disk.",
                    )
                });
            }
            let due = looked.map_or(server || began.elapsed() >= SHOWN_AFTER, |at| {
                at.elapsed() >= EVERY
            });
            if due {
                let first = looked.replace(Instant::now()).is_none();
                let now = said.iter().map(heard_of).sum();
                if first || now != heard {
                    heard = now;
                    let said = shown(said).into();
                    self.show(Some(Work { server, said }));
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if looked.is_some() {
            self.show(None);
        }
        result
    }
}

fn heard_of(said: &Heard) -> usize {
    said.lock().unwrap_or_else(PoisonError::into_inner).heard
}

/// The end of each stream in the order of a failure's text.
fn shown(said: &[Heard]) -> String {
    const LIMIT: usize = 16 * 1024;
    let texts = said.iter().map(|said| {
        let end = said
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .end
            .clone();
        // All of it is gone through, so that a credential is found that the cut goes through.
        let text = redact::tidy(&String::from_utf8_lossy(&end));
        let start = text.ceil_char_boundary(text.len().saturating_sub(LIMIT));
        let cut = redact::redact_from(&text, start);
        match cut.split_once('\n') {
            Some((_, whole)) if start > 0 => whole.to_owned(),
            _ => cut,
        }
    });
    let texts: Vec<_> = texts.filter(|text| !text.trim().is_empty()).collect();
    texts.join("\n")
}
