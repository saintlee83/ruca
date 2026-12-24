//! A value computed off the UI thread and collected by the frame loop.

use eframe::egui;
use std::{io, sync::mpsc};

pub struct Job<T>(mpsc::Receiver<io::Result<T>>);

impl<T: Send + 'static> Job<T> {
    /// Runs `work` on a worker thread and repaints when it returns.
    pub fn start(
        ctx: &egui::Context,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        Self(rx)
    }

    /// Lets the work end first, for at most `limit`, when nothing will poll any more.
    pub fn settle(&self, limit: std::time::Duration) -> Option<io::Result<T>> {
        let ended = self.0.recv_timeout(limit);
        ended.map_or_else(|_| self.poll(), Some)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait<T: Send + 'static>(job: &Job<T>) -> io::Result<T> {
        let deadline = Instant::now() + Duration::from_secs(10);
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
}
