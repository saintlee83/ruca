//! A whole thread of Codex's. Codex begins another file for one that the user took back in
//! Codex's own terminal, lets a fork's file only name where it goes on from, and packs a file that
//! was idle for a week.
use super::RECORD_LIMIT;
use ruzstd::decoding::StreamingDecoder;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    vec,
};
use uuid::Uuid;

/// The most memory a packed file can ask for. Codex packs with 2 MiB.
const WINDOW: u64 = 8 * 1024 * 1024;
/// The most that is read of a packed file: a small one can unpack to any size.
const UNPACKED: u64 = 1024 * 1024 * 1024;

/// A file, and how much of it belongs to the thread if that is not all.
type Part = (PathBuf, Option<u64>);

/// The thread and the part of it that a file holds. The first part has the thread's own ID.
fn named(name: &str) -> Option<(Uuid, Uuid)> {
    let name = name.strip_prefix("rollout-")?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let name = name.strip_suffix(".jsonl")?;
    let (first, part) = match name.split_once('_') {
        Some((first, part)) => (first, Some(part)),
        None => (name, None),
    };
    let thread = first.get(first.len().checked_sub(36)?..)?.parse().ok()?;
    let part = part.map_or(Some(thread), |part| part.parse().ok())?;
    Some((thread, part))
}

/// Codex's session files by the part they hold, each with its thread.
fn files(home: &Path) -> HashMap<Uuid, (Uuid, PathBuf)> {
    let below = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: HashMap<Uuid, (Uuid, PathBuf)> = HashMap::new();
    let days = below(home.join("sessions"))
        .flat_map(|year| below(year.path()))
        .flat_map(|month| below(month.path()));
    for entry in days.flat_map(|day| below(day.path())) {
        let Some((thread, part)) = entry.file_name().to_str().and_then(named) else {
            continue;
        };
        let path = entry.path();
        // For a moment there can be both, and Codex goes by the plain one.
        let packed = path.extension().is_some_and(|kind| kind == "zst");
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && !(packed && found.contains_key(&part))
        {
            found.insert(part, (thread, path));
        }
    }
    found
}

/// Ends with an error where there is more, as part of a session would pass for all of it.
struct AtMost<R>(R, u64);

impl<R: Read> Read for AtMost<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(into)?;
        let left = self.1.checked_sub(read as u64);
        self.1 = left.ok_or_else(|| io::Error::other("Codex's file of it is too large."))?;
        Ok(read)
    }
}

fn open(path: &Path) -> io::Result<Box<dyn Read>> {
    let file = File::open(path)?;
    if path.extension().is_none_or(|kind| kind != "zst") {
        return Ok(Box::new(file));
    }
    let unpacked = StreamingDecoder::new_with_max_window_size(BufReader::new(file), WINDOW);
    Ok(Box::new(AtMost(
        unpacked.map_err(io::Error::other)?,
        UNPACKED,
    )))
}

/// Where the file goes on from, as its first record says.
fn base(path: &Path) -> io::Result<Value> {
    let mut first = Vec::new();
    BufReader::new(open(path)?)
        .take(RECORD_LIMIT as u64)
        .read_until(b'\n', &mut first)?;
    let first: Value = serde_json::from_slice(&first).unwrap_or_default();
    Ok(first["payload"]["history_base"].clone())
}

pub(in crate::chat) struct Whole {
    parts: vec::IntoIter<Part>,
    now: Box<dyn Read>,
    /// Whether the thread began before what is read here, in a file that is gone or, unless
    /// those were asked for, in the thread it is a fork of.
    pub begins_before: bool,
}

impl Read for Whole {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.now.read(into)?;
            if read > 0 || into.is_empty() {
                return Ok(read);
            }
            let Some((path, until)) = self.parts.next() else {
                return Ok(0);
            };
            self.now = Box::new(open(&path)?.take(until.unwrap_or(u64::MAX)));
        }
    }
}

/// The thread as its records stand now, from the start, with those of the threads it is a fork
/// of only if `forks` is set. None where Codex has no file of it.
pub(in crate::chat) fn whole(home: &Path, thread: &str, forks: bool) -> io::Result<Option<Whole>> {
    let Ok(thread) = thread.parse::<Uuid>() else {
        return Ok(None);
    };
    let mut files = files(home);
    // The IDs start with the time.
    let newest = files.iter().filter(|(_, (of, _))| *of == thread);
    let Some(mut part) = newest.map(|(part, _)| *part).max() else {
        return Ok(None);
    };
    let (mut parts, mut until, mut begins_before) = (Vec::<Part>::new(), None, true);
    // Each file only once, so that some that name each other in a circle come to an end.
    while let Some((of, path)) = files.remove(&part)
        && (forks || of == thread)
    {
        let base = base(&path)?;
        parts.push((path, until));
        if base.is_null() {
            begins_before = false;
            break;
        }
        let from = base["thread_id"].as_str().and_then(|id| id.parse().ok());
        let (Some(from), Some(end)) = (from, base["end_byte_offset"].as_u64()) else {
            break;
        };
        (part, until) = (from, Some(end));
    }
    parts.reverse();
    Ok(Some(Whole {
        parts: parts.into_iter(),
        now: Box::new(io::empty()),
        begins_before,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "01a2aeca-8c56-7073-961c-0ff039931522";
    const SECOND: &str = "01a2aeca-c61a-7d91-b29d-4689b12d410c";
    const THIRD: &str = "01a2aeca-e911-7130-86a9-511748350f56";
    const FORK: &str = "01a2aecb-4087-7ad1-bb35-4906672b9c62";

    fn part(home: &Path, day: &str, name: &str, base: Option<(&str, usize)>, rest: &str) -> usize {
        let day = home.join("sessions/2026/12").join(day);
        fs::create_dir_all(&day).unwrap();
        let base = base.map(|(of, end)| serde_json::json!({"thread_id":of,"end_byte_offset":end}));
        let meta = serde_json::json!({"type":"session_meta","payload":{"history_base":base}});
        let text = format!("{meta}\n{rest}");
        let file = day.join(format!("rollout-2026-12-26T05-00-39-{name}.jsonl"));
        fs::write(file, &text).unwrap();
        text.len() - rest.len()
    }

    fn said(home: &Path, thread: &str, forks: bool) -> (Vec<String>, bool) {
        let whole = whole(home, thread, forks).unwrap().unwrap();
        let begins_before = whole.begins_before;
        let lines = BufReader::new(whole).lines().map(Result::unwrap);
        (
            lines.filter(|line| !line.starts_with('{')).collect(),
            begins_before,
        )
    }

    #[test]
    fn a_thread_taken_back_twice_and_its_fork_are_read_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        assert!(whole(home, THREAD, true).unwrap().is_none());
        // As Codex 0.180 writes them, the later ones on another day.
        let start = part(home, "26", THREAD, None, "one\ntaken back\n");
        assert_eq!(said(home, THREAD, false).0, ["one", "taken back"]);
        let second = format!("{THREAD}_{SECOND}");
        let next = part(
            home,
            "28",
            &second,
            Some((THREAD, start + 4)),
            "two\ngone\n",
        );
        let third = format!("{THREAD}_{THIRD}");
        let end = part(
            home,
            "30",
            &third,
            Some((SECOND, next + 4)),
            "three\nlater\n",
        );
        let shown = |lines: &[&str]| lines.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            said(home, THREAD, false),
            (shown(&["one", "two", "three", "later"]), false)
        );
        part(home, "31", FORK, Some((THIRD, end + 6)), "own\n");
        assert_eq!(
            said(home, FORK, true),
            (shown(&["one", "two", "three", "own"]), false)
        );
        assert_eq!(said(home, FORK, false), (shown(&["own"]), true));
        // A part that is gone takes what was before it along.
        fs::remove_dir_all(home.join("sessions/2026/12/28")).unwrap();
        assert_eq!(
            said(home, THREAD, false),
            (shown(&["three", "later"]), true)
        );
    }

    #[test]
    fn files_that_name_each_other_end() {
        let temp = tempfile::tempdir().unwrap();
        let second = format!("{THREAD}_{SECOND}");
        part(temp.path(), "26", THREAD, Some((SECOND, 9000)), "one\n");
        part(temp.path(), "26", &second, Some((THREAD, 9000)), "two\n");
        let shown = vec!["one".to_owned(), "two".to_owned()];
        assert_eq!(said(temp.path(), THREAD, true), (shown, true));
    }

    #[test]
    fn a_file_that_unpacks_to_too_much_is_not_taken_for_a_whole_one() {
        let mut read = Vec::new();
        AtMost(&b"four"[..], 4).read_to_end(&mut read).unwrap();
        assert_eq!(read, b"four");
        let error = AtMost(&b"four"[..], 3).read_to_end(&mut read).unwrap_err();
        assert_eq!(error.to_string(), "Codex's file of it is too large.");
    }

    #[test]
    fn a_packed_file_is_read_like_the_plain_one() {
        let temp = tempfile::tempdir().unwrap();
        let day = temp.path().join("sessions/2026/12/26");
        fs::create_dir_all(&day).unwrap();
        // `zstd` of {"type":"session_meta","payload":{}} and a line "packed".
        let packed = ruzstd::encoding::compress_to_vec(
            &b"{\"type\":\"session_meta\",\"payload\":{}}\npacked\n"[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let name = format!("rollout-2026-12-26T05-00-39-{THREAD}.jsonl");
        fs::write(day.join(format!("{name}.zst")), packed).unwrap();
        assert_eq!(said(temp.path(), THREAD, true).0, ["packed"]);
        fs::write(day.join(name), "{}\nplain\n").unwrap();
        assert_eq!(said(temp.path(), THREAD, true).0, ["plain"]);
    }
}
