//! Runs the formatter the profile's owner chose for a project over a file's text.

use crate::{Desktop, document::Document, job::Job};
use cap_std::fs::Dir;
use eframe::egui;
use ruca_workspace::formatter::{Formatter, Include};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a formatter may take before the file is saved without it.
pub(crate) const LIMIT: Duration = Duration::from_secs(5);
/// One byte more than a file the editor saves can hold, so that output cut short is told apart.
const MAX_BYTES: u64 = crate::document::MAX_BYTES as u64 + 1;

fn drain(from: impl Read + Send + 'static, to: mpsc::Sender<(bool, Vec<u8>)>, errors: bool) {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = from.take(MAX_BYTES).read_to_end(&mut bytes);
        let _ = to.send((errors, bytes));
    });
}

/// The text as the formatter leaves it, or `None` for a file it is not chosen for. `file` is
/// the path inside `workspace`. The program reads the text on its input and prints the result.
pub fn format(
    config: &Formatter,
    workspace: &Path,
    file: &Path,
    text: &str,
) -> io::Result<Option<String>> {
    // A name that is not UTF-8 matches no pattern.
    let parts: Option<Vec<&str>> = file.iter().map(|part| part.to_str()).collect();
    let include = Include::compile(&config.include)?;
    let Some(parts) = parts.filter(|parts| include.matches(parts)) else {
        return Ok(None);
    };
    // A script names the program that runs it, such as node, which only the login shell may find.
    // Before the look at the program, which can change meanwhile.
    ruca_sessions::chat::shell_env::settle();
    // The program that was chosen, not whatever has taken its place since.
    if Formatter::hash(&std::fs::File::open(&config.program)?)? != config.sha256 {
        return Err(io::Error::other(
            "the formatter is not the program that was chosen; save the project's settings to choose it as it is now",
        ));
    }
    let absolute = workspace.join(file);
    // A file named like an option or a response file is not read as one.
    let relative = match parts.join("/") {
        path if path.starts_with(['-', '@']) => format!("./{path}"),
        path => path,
    };
    let args = config.args.iter().map(|arg| {
        arg.replace("${file}", &absolute.to_string_lossy())
            .replace("${relativeFile}", &relative)
    });
    let mut command = Command::new(&config.program);
    crate::login_path::lend(&mut command, workspace);
    let mut child = command
        .args(args)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (mut input, output, errors) = (
        child.stdin.take().expect("piped"),
        child.stdout.take().expect("piped"),
        child.stderr.take().expect("piped"),
    );
    // Written beside the reading, so that neither side waits on a full pipe.
    let typed = text.to_owned();
    std::thread::spawn(move || input.write_all(typed.as_bytes()));
    let (to, from) = mpsc::channel();
    drain(output, to.clone(), false);
    drain(errors, to, true);
    let until = Instant::now() + LIMIT;
    let mut read = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        match from.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok((errors, bytes)) => read[usize::from(errors)] = bytes,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("the formatter took longer than 5 seconds"));
            }
        }
    }
    let [output, errors] = read;
    // Never saved: the rest of the file would be lost.
    if output.len() as u64 >= MAX_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other(
            "the formatter printed more than the 4 MiB the editor can save",
        ));
    }
    // A program may close its output and still not end: the same deadline holds.
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("the formatter took longer than 5 seconds"));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    if !status.success() {
        let said = String::from_utf8_lossy(&errors);
        let said: String = said.trim().chars().take(300).collect();
        return Err(io::Error::other(if said.is_empty() {
            "the formatter failed".to_owned()
        } else {
            said
        }));
    }
    let formatted = String::from_utf8(output)
        .map_err(|_| io::Error::other("the formatter printed text that is not UTF-8"))?;
    // A program that prints nothing did not format: the file is not emptied for it.
    if formatted.trim().is_empty() && !text.trim().is_empty() {
        return Err(io::Error::other("the formatter printed nothing"));
    }
    Ok(Some(formatted))
}

/// A file that was saved as typed and whose formatter still runs.
pub(crate) struct Formatting {
    workspace: PathBuf,
    path: PathBuf,
    saved: String,
    job: Job<Option<String>>,
}

impl Formatting {
    pub fn of(&self, workspace: &Path, path: &Path) -> bool {
        self.path == path && self.workspace == workspace
    }
}

impl Desktop {
    /// Runs the project's formatter, when it has one, over an open file that was just saved.
    /// Only a save by hand does this: text that changes under the cursor while typing is
    /// worse than text that waits for its formatting.
    pub(crate) fn format_saved(&mut self, ctx: &egui::Context, path: &Path) {
        let (Some(project), Some(workspace), Some(explorer)) =
            (&self.project, &self.workspace, &self.explorer)
        else {
            return;
        };
        let open = explorer.documents.iter().find(|doc| doc.path == path);
        let Some(doc) = open.filter(|doc| self.settings.format_on_save && !doc.read_only) else {
            return;
        };
        // A newer save of the file takes the place of the one still being formatted.
        self.formatting.retain(|other| !other.of(workspace, path));
        let (store, project) = (self.store.clone(), project.path.clone());
        let (folder, file, text) = (workspace.clone(), path.to_owned(), doc.text.to_string());
        self.formatting.push(Formatting {
            workspace: workspace.clone(),
            path: path.to_owned(),
            saved: text.clone(),
            job: Job::start(ctx, move || match store.formatter(&project)? {
                Some(config) => format(&config, &folder, &file, &text),
                None => Ok(None),
            }),
        });
    }

    /// Writes what the formatters have printed. `wait` is for those still running when no later
    /// frame will ask again.
    pub(crate) fn poll_formatting(&mut self, wait: Duration) {
        let until = Instant::now() + wait;
        for file in std::mem::take(&mut self.formatting) {
            let left = until.saturating_duration_since(Instant::now());
            let Some(result) = file.job.settle(left) else {
                self.formatting.push(file);
                continue;
            };
            // A file its formatter refuses stays as typed, and the window says why.
            if let Err(error) = result.and_then(|text| self.keep_formatted(&file, text)) {
                let name = file.path.display();
                self.error = Some(format!("Saved {name} without formatting: {error}."));
            }
        }
    }

    /// Writes the formatted text, unless the file was typed in or changed on disk since. A
    /// file whose tab was closed meanwhile is formatted too.
    fn keep_formatted(&mut self, file: &Formatting, text: Option<String>) -> io::Result<()> {
        let Some(text) = text.filter(|text| *text != file.saved) else {
            return Ok(());
        };
        ruca_workspace::reach::answers(&file.workspace)?;
        let crlf = self.save_line_endings();
        let here = self.workspace.as_ref() == Some(&file.workspace);
        let open = self.explorer.as_mut().filter(|_| here).and_then(|e| {
            let doc = e.documents.iter_mut().find(|doc| doc.path == file.path)?;
            Some((&*e.root, doc))
        });
        let mut closed;
        let (root, doc) = match open {
            Some(open) => open,
            None => {
                // One that was moved or deleted since has nothing to format.
                let folder = Dir::open_ambient_dir(&file.workspace, cap_std::ambient_authority());
                let Ok(found) = folder.and_then(|root| {
                    let doc = Document::open(&root, file.path.clone())?;
                    Ok((root, doc))
                }) else {
                    return Ok(());
                };
                closed = found;
                (&closed.0, &mut closed.1)
            }
        };
        let workspace = &file.workspace;
        if doc.dirty() || doc.text != file.saved || doc.changed(root, workspace)? {
            return Ok(());
        }
        doc.save_prepared(
            root,
            workspace,
            self.settings.final_newline,
            crlf,
            Some(text),
        )?;
        if let Some(review) = self.conflict_reviews.get_mut(&file.workspace) {
            review.formatted(&file.path, &file.saved, &doc.text);
        }
        self.review.invalidate();
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_chosen_program_formats_the_files_it_is_chosen_for() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let program = |name: &str, script: &str| -> io::Result<_> {
            let path = folder.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            // macOS looks at a program before its first start, for seconds while it has many to
            // look at. The limit is for what the program does.
            Command::new(&path).stdin(Stdio::null()).output()?;
            Ok(path)
        };
        let workspace = folder.path().join("w");
        std::fs::create_dir(&workspace)?;
        let chosen = |path: &Path, args: &[&str]| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect();
            Formatter::selected(path, args, vec!["**/*.txt".into()])
        };
        let run = |config: &Formatter, file: &str| {
            let said = format(config, &workspace, Path::new(file), "hello\n");
            said.map_err(|e| e.to_string())
        };

        // The text goes in and comes out, with the file's name where the arguments ask.
        let upper = program("upper", r#"tr a-z A-Z; echo "$1""#)?;
        let config = chosen(&upper, &["in ${relativeFile}"])?;
        let formatted = run(&config, "src/notes.txt");
        assert_eq!(formatted, Ok(Some("HELLO\nin src/notes.txt\n".into())));
        // A name that starts like an option reaches the program as a path.
        let config = chosen(&upper, &["${relativeFile}"])?;
        assert_eq!(
            run(&config, "-rf.txt"),
            Ok(Some("HELLO\n./-rf.txt\n".into()))
        );
        // Another kind of file, and a hidden one, are left alone.
        assert_eq!(run(&config, "src/notes.md"), Ok(None));
        assert_eq!(run(&config, ".git/notes.txt"), Ok(None));

        // A failure says what the program said, and no output is not a result.
        let broken = program("broken", "cat >/dev/null; echo 'line 3: no' >&2; exit 2")?;
        let said = run(&chosen(&broken, &[])?, "a.txt");
        assert_eq!(said, Err("line 3: no".into()));
        let silent = program("silent", "cat >/dev/null")?;
        let said = run(&chosen(&silent, &[])?, "a.txt");
        assert_eq!(said, Err("the formatter printed nothing".into()));

        // Text up to the editor's limit comes back whole, and more is refused, never cut short.
        let extra = folder.path().join("extra");
        std::fs::write(&extra, "x")?;
        let cat = Path::new("/bin/cat");
        let same = chosen(cat, &[])?;
        let more = chosen(cat, &["-", &extra.to_string_lossy()])?;
        let large = "x".repeat(crate::document::MAX_BYTES);
        let whole = |config| format(config, &workspace, Path::new("a.txt"), &large);
        assert!(whole(&same)?.is_some_and(|text| text == large));
        assert!(whole(&more).is_err());

        // A program replaced after it was chosen is not run.
        std::fs::write(&upper, "#!/bin/sh\ntouch ran\n")?;
        assert!(
            run(&config, "a.txt")
                .unwrap_err()
                .contains("not the program")
        );
        assert!(!workspace.join("ran").exists());
        Ok(())
    }

    type Window = egui_kittest::Harness<'static, Desktop>;

    /// Types `text` at the end of the file "notes", saves it by hand, and gives what is on disk.
    fn save(h: &mut Window, text: &str) -> io::Result<String> {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let explorer = app.explorer.as_mut().unwrap();
        explorer.preview("notes".into())?;
        explorer.documents[explorer.active].text.push_str(text);
        assert!(app.save_file(&ctx));
        assert_eq!(app.formatting.len(), 1);
        std::fs::read_to_string(app.workspace.as_ref().unwrap().join("notes"))
    }

    /// Lets the formatter go on, and keeps drawing until its result was taken.
    fn release(h: &mut Window, gate: &Path) -> io::Result<String> {
        std::fs::write(gate, "")?;
        let until = Instant::now() + Duration::from_secs(90);
        while !h.state().formatting.is_empty() {
            assert!(Instant::now() < until, "the formatter never ended");
            std::thread::sleep(Duration::from_millis(10));
            h.run_steps(1);
        }
        std::fs::remove_file(gate)?;
        std::fs::read_to_string(h.state().workspace.as_ref().unwrap().join("notes"))
    }

    #[test]
    fn a_save_never_waits_for_the_formatter_and_nothing_typed_meanwhile_is_lost() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let gate = root.path().join("go");
        // Waits for the gate, then prints its input in capitals.
        let script = r#"BEGIN { while ((getline l < ARGV[1]) < 0) system("sleep 0.02"); ARGV[1] = "" }
            { printf "%s", toupper($0) }"#;
        let args = vec![script.replace('\n', " "), gate.display().to_string()];
        let config = Formatter::selected(Path::new("/usr/bin/awk"), args, vec!["notes".into()])?;
        let project = h.state().project.clone().unwrap();
        h.state().store.set_formatter(&project.path, Some(config))?;

        // The save is on disk while the program still runs, and its result follows.
        assert_eq!(save(&mut h, " one")?, "local-only one");
        assert_eq!(release(&mut h, &gate)?, "LOCAL-ONLY ONE");
        let text = |h: &Window| {
            h.state().explorer.as_ref().unwrap().documents[0]
                .text
                .clone()
        };
        assert_eq!(text(&h), "LOCAL-ONLY ONE");

        // Text typed meanwhile stays, as an edit that is not saved yet.
        assert_eq!(save(&mut h, " two")?, "LOCAL-ONLY ONE two");
        let explorer = h.state_mut().explorer.as_mut().unwrap();
        explorer.documents[0].text.push_str(" typed");
        assert_eq!(release(&mut h, &gate)?, "LOCAL-ONLY ONE two");
        assert_eq!(text(&h), "LOCAL-ONLY ONE two typed");
        assert!(h.state().has_edits());

        // A file closed right after its save is on disk, and formatted all the same.
        assert_eq!(save(&mut h, " end")?, "LOCAL-ONLY ONE two typed end");
        h.state_mut().explorer.as_mut().unwrap().documents.clear();
        assert_eq!(release(&mut h, &gate)?, "LOCAL-ONLY ONE TWO TYPED END");

        // Another program's change meanwhile is not written over.
        assert_eq!(save(&mut h, " x")?, "LOCAL-ONLY ONE TWO TYPED END x");
        let notes = h.state().workspace.as_ref().unwrap().join("notes");
        std::fs::write(&notes, "from elsewhere")?;
        assert_eq!(release(&mut h, &gate)?, "from elsewhere");
        assert_eq!(h.state().error, None);
        Ok(())
    }

    #[test]
    fn a_settled_conflict_is_marked_once_its_file_is_formatted_or_the_window_says_it_is_not()
    -> io::Result<()> {
        use crate::conflicts::tests as review;
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let markers = b"<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";
        let repo = review::repository(root.path(), &[("file", b"123", Some(markers))]);
        let mut h = review::window(root.path(), &repo);
        let gate = root.path().join("go");
        // Waits for the gate, then prints its input in capitals.
        let script = r#"BEGIN { while ((getline l < ARGV[1]) < 0) system("sleep 0.02"); ARGV[1] = "" } { print toupper($0) }"#;
        let args = vec![script.to_owned(), gate.display().to_string()];
        let config = Formatter::selected(Path::new("/usr/bin/awk"), args, vec!["file".into()])?;
        h.state().store.set_formatter(&repo, Some(config))?;
        let settle = |h: &mut Window, button: &str| {
            review::wait(h, "Conflict 1 of 1");
            h.get_by_label(button).click();
            review::wait(h, "Save and mark as resolved");
            h.get_by_label("Save and mark as resolved").click();
            h.run_steps(20);
            assert_eq!(h.state().formatting.len(), 1);
        };
        let conflicts = || ruca_workspace::index::conflict::unmerged(&repo).map(|now| now.len());
        let read = || std::fs::read_to_string(repo.join("file"));
        let formatted = |h: &mut Window, text: &str| {
            std::fs::write(&gate, "").unwrap();
            let until = Instant::now() + Duration::from_secs(90);
            while !h.state().formatting.is_empty() {
                assert!(Instant::now() < until, "the formatter never ended");
                std::thread::sleep(Duration::from_millis(10));
                h.run_steps(1);
            }
            std::fs::remove_file(&gate).unwrap();
            assert_eq!(read().unwrap(), text);
        };

        // Closed before that, the review marks nothing.
        settle(&mut h, "Accept Current");
        assert_eq!((read()?, conflicts()?), ("mine\n".to_owned(), 1));
        let index = h.state().benches[&repo].index_of(&crate::tabs::Tab::Conflicts.key());
        h.state_mut().close_or_ask(&repo, index.unwrap());
        h.run_steps(3);
        let error = h.state_mut().error.take().unwrap_or_default();
        assert!(
            error.starts_with("file was saved, but not marked as resolved"),
            "{error}"
        );
        formatted(&mut h, "MINE\n");
        assert_eq!(conflicts()?, 1);

        std::fs::write(repo.join("file"), markers)?;
        h.state_mut().open_conflicts(&repo);
        settle(&mut h, "Accept Incoming");
        formatted(&mut h, "THEIRS\n");
        review::wait(&mut h, "All conflicts resolved");
        assert_eq!(conflicts()?, 0);
        assert_eq!(h.state().error, None);
        Ok(())
    }
}
