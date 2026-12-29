//! A value computed off the UI thread and collected by the frame loop.

use eframe::egui;
use ruca_workspace::reach;
use std::{io, path::Path, sync::mpsc};

pub struct Job<T>(mpsc::Receiver<io::Result<T>>);

impl<T: Send + 'static> Job<T> {
    /// Runs `work` on a worker thread and repaints when it returns.
    #[cfg_attr(test, track_caller)]
    pub fn start(
        ctx: &egui::Context,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        #[cfg(test)]
        let running = calm::Running::new(ctx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            #[cfg(test)]
            drop(running);
            ctx.request_repaint();
        });
        Self(rx)
    }

    /// The same for work on the disk with the folder at `path`, which does not begin while that does
    /// not answer: what hangs in it might never end.
    #[cfg_attr(test, track_caller)]
    pub fn on(
        ctx: &egui::Context,
        path: &Path,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> Self {
        let path = path.to_owned();
        Self::start(ctx, move || {
            reach::answers(&path)?;
            work()
        })
    }

    /// Lets the work end first, for at most `limit`, when nothing will poll any more.
    pub fn settle(&self, limit: std::time::Duration) -> Option<io::Result<T>> {
        let ended = self.0.recv_timeout(limit);
        ended.map_or_else(|_| self.poll(), Some)
    }

    /// Lets work on the disk with the folder at `path` end first, however long it takes, unless
    /// that disk does not answer.
    pub fn settle_on(&self, path: &Path) -> Option<io::Result<T>> {
        loop {
            let ended = self.settle(crate::reach::LIMIT);
            if ended.is_some() || reach::answers(path).is_err() {
                return ended;
            }
        }
    }

    /// The result once the work is done, `None` while it runs. Drop the job after it reports:
    /// a worker that ended without a result, as a spent one has, reports an error.
    pub fn poll(&self) -> Option<io::Result<T>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(io::Error::other(
                "The background task stopped unexpectedly.",
            ))),
        }
    }
}

/// For tests: when a window has nothing left to read. An answer that comes between the look for a
/// button and the press on it can move that button away.
#[cfg(test)]
pub(crate) mod calm {
    use super::egui;
    use egui_kittest::Harness;
    use std::{
        io,
        panic::Location,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    /// Windows moves and deletes no file that a worker of the window still reads.
    pub(crate) fn once_free(act: impl Fn() -> io::Result<()>) -> io::Result<()> {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            match act() {
                Err(e)
                    if cfg!(windows) && e.raw_os_error() == Some(32) && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                done => return done,
            }
        }
    }

    /// Where the jobs of a window were started that still work.
    type Started = Arc<Mutex<Vec<&'static Location<'static>>>>;

    fn started(ctx: &egui::Context) -> Started {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Started>("running-jobs".into())
                .clone()
        })
    }

    pub(super) struct Running(Started, &'static Location<'static>);

    impl Running {
        #[track_caller]
        pub(super) fn new(ctx: &egui::Context) -> Self {
            let (started, at) = (started(ctx), Location::caller());
            started.lock().unwrap().push(at);
            Self(started, at)
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let mut started = self.0.lock().unwrap();
            let at = started.iter().position(|at| *at == self.1).unwrap();
            started.swap_remove(at);
        }
    }

    /// Steps until no job works any more and what they brought is drawn.
    #[track_caller]
    pub(crate) fn settle<S>(h: &mut Harness<'_, S>) {
        let started = started(&h.ctx);
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut quiet = 0;
        // What one job brought can start the next one a frame later.
        while quiet < 3 {
            let running = started.lock().unwrap().clone();
            h.run_steps(1);
            if running.is_empty() {
                quiet += 1;
                continue;
            }
            quiet = 0;
            assert!(Instant::now() < deadline, "these still work: {running:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait<T: Send + 'static>(job: &Job<T>) -> io::Result<T> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            assert!(Instant::now() < deadline, "the job never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_job_hands_over_its_result_and_reports_a_dead_worker() {
        let ctx = egui::Context::default();
        assert_eq!(wait(&Job::start(&ctx, || Ok(7))).unwrap(), 7);
        let failed = Job::<u8>::start(&ctx, || Err(io::Error::other("no")));
        assert_eq!(wait(&failed).unwrap_err().to_string(), "no");
        let died = Job::<u8>::start(&ctx, || panic!("worker died"));
        assert!(wait(&died).unwrap_err().to_string().contains("stopped"));
    }

    #[cfg(unix)]
    #[test]
    fn work_on_a_silent_disk_neither_begins_nor_holds_up_the_end() -> io::Result<()> {
        use crate::reach::tests::{Away, profile, quickly};
        let root = tempfile::tempdir()?;
        profile(root.path(), &["alpha"], "alpha")?;
        let path = root.path().join("alpha");
        let ctx = egui::Context::default();
        // It ends, and its result counts, however long it takes on a disk that answers.
        let slow = || {
            std::thread::sleep(crate::reach::LIMIT + Duration::from_secs(1));
            Ok(7)
        };
        let slow = Job::start(&ctx, slow);
        let disk = &path;
        quickly(move || assert_eq!(slow.settle_on(disk).unwrap().unwrap(), 7));

        let away = Away::new(&path)?;
        let (go, wait) = mpsc::channel::<()>();
        let hangs = Job::start(&ctx, move || wait.recv().map_err(io::Error::other));
        quickly(move || assert!(hangs.settle_on(disk).is_none()));
        let (begun, ran) = mpsc::channel();
        let asked = Job::on(&ctx, &path, move || {
            begun.send(()).map_err(io::Error::other)
        });
        let refused = asked.settle(Duration::from_secs(60)).unwrap();
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(ran.try_recv().is_err());
        away.end()?;
        drop(go);
        Ok(())
    }
}
