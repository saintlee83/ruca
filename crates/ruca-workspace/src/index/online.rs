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
        self.stopped.load(Ordering::Relaxed) || self.leaving.load(Ordering::Relaxed)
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

    /// Runs a `cmd` that asks a server until it ends or is stopped with whatever it started.
    pub(super) fn finish(&self, cmd: Command, said: &Heard) -> io::Result<ExitStatus> {
        let ended = self.run(cmd, std::slice::from_ref(said), true);
        #[cfg(test)]
        super::remote::pull_policy_tests::ENDED
            .with_borrow(|then| then.iter().for_each(|then| then()));
        ended
    }

    /// The same for one that works in the checkout alone.
    pub(super) fn local(&self, cmd: Command, said: &[Heard]) -> io::Result<ExitStatus> {
        self.run(cmd, said, false)
    }

    fn run(&self, mut cmd: Command, said: &[Heard], server: bool) -> io::Result<ExitStatus> {
        if self.halted(server) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        // It holds an end of each pipe.
        drop(cmd);
        let began = Instant::now();
        let (mut heard, mut looked) = (0, None::<Instant>);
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
            if self.halted(server) {
                #[cfg(unix)]
                let gone = {
                    let end = end(&mut child);
                    self.git_killed.fetch_or(end.git_killed, Ordering::Relaxed);
                    end.gone
                };
                #[cfg(not(unix))]
                let gone = {
                    super::remote::stop(&mut child, super::remote::GRACE);
                    true
                };
                break Err(if gone {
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
