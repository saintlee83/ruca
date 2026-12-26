use super::*;
use std::{fs, io::Write, path::Path};

fn line(kind: &str, text: &str) -> String {
    format!(r#"{{"type":"{kind}","message":{{"content":[{{"type":"text","text":"{text}"}}]}}}}"#)
        + "\n"
}

struct Log {
    path: PathBuf,
    tail: Tail,
    turns: CliTurns,
}

impl Log {
    fn new(folder: &Path) -> Self {
        Self {
            path: folder.join("log.jsonl"),
            tail: Tail::default(),
            turns: CliTurns::new(Provider::Claude),
        }
    }

    fn add(&self, text: &str) {
        let mut file = File::options()
            .append(true)
            .create(true)
            .open(&self.path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// Whether there was anything new, and what is said now.
    fn read(&mut self) -> (bool, Vec<(String, String)>) {
        let new = self.tail.read(self.path.clone(), &mut self.turns).unwrap();
        let turns = self.turns.turns(false).into_iter();
        (new, turns.map(|turn| (turn.prompt, turn.answer)).collect())
    }
}

fn said(all: &[(&str, &str)]) -> Vec<(String, String)> {
    let all = all.iter();
    all.map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn only_what_was_added_is_read_and_a_half_written_line_waits() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let mut log = Log::new(folder.path());
    let first = line("user", "one") + &line("assistant", "1");
    log.add(&first);
    assert_eq!(log.read(), (true, said(&[("one", "1")])));
    assert_eq!(log.read(), (false, said(&[("one", "1")])));
    let more = line("assistant", "and more");
    let (half, rest) = more.split_at(20);
    log.add(half);
    assert_eq!(log.read().1, said(&[("one", "1")]));
    assert_eq!(log.tail.at, first.len() as u64, "it is not lost");
    // What was read is not looked at again: here it would tell of a change.
    let mut file = File::options().write(true).open(&log.path)?;
    file.write_all(first.replace("one", "two").as_bytes())?;
    log.add(rest);
    assert_eq!(log.read().1, said(&[("one", "1\n\nand more")]));
    // A line the agent could not finish spoils only itself.
    log.add("{\"type\":\"user\",\"mess\n");
    log.add(&line("user", "three"));
    let all = said(&[("one", "1\n\nand more"), ("three", "")]);
    assert_eq!(log.read().1, all);
    Ok(())
}

#[test]
fn a_file_that_was_cut_or_replaced_is_read_anew() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let mut log = Log::new(folder.path());
    let first = line("user", "one") + &line("assistant", "1");
    log.add(&first);
    log.read();
    // Shorter, and then longer than it was with other words before.
    fs::write(&log.path, line("user", "two"))?;
    assert_eq!(log.read().1, said(&[("two", "")]));
    let longer = "x".repeat(400);
    fs::write(&log.path, line("user", &longer) + &line("assistant", "3"))?;
    assert_eq!(log.read().1, said(&[(&longer, "3")]));
    // Another file with the same end where it was read up to.
    #[cfg(unix)]
    {
        let other = folder.path().join("other");
        let text = fs::read_to_string(&log.path)?.replace("xxx", "yyy");
        fs::write(&other, text + &line("assistant", "4"))?;
        fs::rename(&other, &log.path)?;
        let shown = log.read().1;
        assert!(shown[0].0.starts_with("yyy") && shown[0].1 == "3\n\n4");
    }
    fs::remove_file(&log.path)?;
    let gone = log.tail.read(log.path.clone(), &mut log.turns);
    assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::NotFound);
    Ok(())
}

#[test]
fn of_a_very_long_file_the_end_is_read_and_a_line_no_agent_writes_is_passed_over() -> io::Result<()>
{
    let folder = tempfile::tempdir()?;
    let mut log = Log::new(folder.path());
    let long = "x".repeat(MOST as usize + 10);
    log.add(&(line("user", "too far back") + &line("assistant", &long)));
    log.add(&(line("user", "one") + &line("assistant", "1")));
    assert_eq!(log.read().1, said(&[("one", "1")]));
    assert!(log.turns.earlier());
    // The line grows past the limit between two looks.
    log.add(&long[..MOST as usize - 5]);
    log.read();
    log.add(&long[..100]);
    log.read();
    log.add("\n");
    log.add(&line("assistant", "2"));
    assert_eq!(log.read().1, said(&[("one", "1\n\n2")]));
    Ok(())
}
