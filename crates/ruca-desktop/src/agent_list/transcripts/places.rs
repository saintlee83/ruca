//! Where the folders that agents recorded really are. An agent can have been started through
//! a link, and a workspace is known by its real path.
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

/// The longest a scan waits for the folders' paths.
const WAIT: Duration = Duration::from_secs(2);
/// How many folders on a drive that does not answer may each keep a thread waiting.
const MAX_STUCK: usize = 4;

type Found = (PathBuf, PathBuf);

#[derive(Default)]
pub(super) struct Places {
    known: HashMap<PathBuf, PathBuf>,
    /// Folders that did not answer in time, and where their answer comes when it does.
    stuck: Vec<(PathBuf, Receiver<Found>)>,
}

impl Places {
    /// The folder's real path; as recorded when it is gone or has not answered.
    pub(super) fn of(&self, folder: &Path) -> PathBuf {
        self.known
            .get(folder)
            .map_or(folder, PathBuf::as_path)
            .to_owned()
    }

    /// Looks up each folder once, and says whether some are left for another pass.
    pub(super) fn look(&mut self, folders: HashSet<PathBuf>) -> bool {
        self.look_with(folders, WAIT, ruca_workspace::canonical_path)
    }

    fn look_with(
        &mut self,
        folders: HashSet<PathBuf>,
        wait: Duration,
        real: impl Fn(&Path) -> io::Result<PathBuf> + Send + 'static,
    ) -> bool {
        let known = &mut self.known;
        self.stuck.retain(|(folder, late)| {
            known.extend(late.try_iter());
            !known.contains_key(folder)
        });
        known.retain(|folder, _| folders.contains(folder));
        if self.stuck.len() >= MAX_STUCK {
            return false;
        }
        let mut folders: Vec<_> = folders
            .into_iter()
            .filter(|folder| self.stuck.iter().all(|(stuck, _)| stuck != folder))
            .collect();
        // Those without an answer first, so that every pass gets further.
        folders.sort_by_key(|folder| known.contains_key(folder));
        let (tx, rx) = mpsc::channel();
        let asked = folders.clone();
        // Nothing can interrupt a lookup, so it must not run on the thread that waits for it.
        std::thread::spawn(move || {
            for folder in asked {
                let place = real(&folder).unwrap_or_else(|_| folder.clone());
                if tx.send((folder, place)).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + wait;
        for at in 0..folders.len() {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok((folder, place)) => known.insert(folder, place),
                Err(_) => {
                    // Without an answer it is waited for again only when this one comes.
                    known.remove(&folders[at]);
                    self.stuck.push((folders.swap_remove(at), rx));
                    return folders[at..]
                        .iter()
                        .any(|folder| !known.contains_key(folder));
                }
            };
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_does_not_answer_holds_up_no_other() {
        let (answer, held) = mpsc::channel::<()>();
        let folders = || HashSet::from(["hung", "a", "b"].map(PathBuf::from));
        let mut places = Places::default();
        let wait = Duration::from_millis(300);
        let held = std::sync::Mutex::new(held);
        let mut more = places.look_with(folders(), wait, move |folder| {
            if folder == Path::new("hung") {
                let _ = held.lock().unwrap().recv();
            }
            Ok(Path::new("real").join(folder))
        });
        assert_eq!(places.of(Path::new("hung")), Path::new("hung"));
        assert_eq!(places.stuck.len(), 1);
        for _ in 0..2 {
            if more {
                more = places.look_with(folders(), Duration::from_secs(20), |folder| {
                    assert_ne!(folder, Path::new("hung"), "asked for again");
                    Ok(Path::new("real").join(folder))
                });
            }
        }
        assert!(!more);
        assert_eq!(places.of(Path::new("a")), Path::new("real/a"));
        assert_eq!(places.of(Path::new("b")), Path::new("real/b"));

        // It answers late, and a folder that is gone keeps the path it was recorded with.
        answer.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while !places.stuck.is_empty() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
            places.look_with(folders(), Duration::from_secs(20), |_| {
                Err(io::ErrorKind::NotFound.into())
            });
        }
        assert_eq!(places.of(Path::new("a")), Path::new("a"));
        assert!(places.known.contains_key(Path::new("hung")));
    }
}
