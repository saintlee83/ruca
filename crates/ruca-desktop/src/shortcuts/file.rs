//! Profile-local shortcut overrides. A reload changes the entire active map
//! in one frame, or leaves the last working map and reports a diagnostic.
mod chord;
mod document;
mod editor;
#[cfg(test)]
mod tests;

use super::{Chord, Chords, Command};
use crate::{Desktop, egui, job::Job};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use document::Document;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const NAME: &str = "keybindings.json";
const LIMIT: usize = 256 * 1024;
const DEBOUNCE: Duration = Duration::from_millis(160);
const FALLBACK: Duration = Duration::from_secs(3);
/// macOS can drop a notice or hold it back for minutes, so the file is also read now and then.
const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

fn directory(path: &Path) -> io::Result<Dir> {
    Dir::open_ambient_dir(path, cap_std::ambient_authority())
}

fn options() -> OpenOptions {
    let mut open = OpenOptions::new();
    open.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NONBLOCK);
    }
    open
}

fn read(profile: &Path) -> io::Result<Option<Vec<u8>>> {
    let dir = directory(profile)?;
    match dir.symlink_metadata(NAME) {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => {
            return Err(io::Error::other(
                "Expected a regular keybindings.json file.",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let file = dir.open_with(NAME, &options())?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "Expected a regular keybindings.json file.",
        ));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other("Keybindings must fit in 256 KiB."));
    }
    Ok(Some(bytes))
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Keybindings changed on disk. Reload the file and review your changes before saving.",
    )
}

fn write(profile: &Path, previous: Option<&[u8]>, bytes: &[u8]) -> io::Result<()> {
    let lock = directory(profile)?
        .open_with("keybindings.json.lock", options().write(true).create(true))?
        .into_std();
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("Invalid keybindings lock file."));
    }
    lock.try_lock().map_err(io::Error::from)?;
    let result = (|| {
        let path = profile.join(NAME);
        let mut partial = tempfile::NamedTempFile::new_in(profile)?;
        partial.write_all(bytes)?;
        partial.as_file().sync_all()?;
        // Check the exact bytes after the temporary file has been flushed.
        if read(profile)?.as_deref() != previous {
            return Err(changed());
        }
        if previous.is_some() {
            partial.persist(path)?;
        } else {
            partial.persist_noclobber(path)?;
        }
        Ok(())
    })();
    let _ = lock.unlock();
    result
}

pub(crate) struct Keybindings {
    profile: PathBuf,
    // Preserve the original profile if its migration is blocked.
    pub(crate) legacy: Chords,
    bytes: Option<Vec<u8>>,
    document: Document,
    problem: Option<String>,
    editor: Option<editor::Draft>,
    // Watch the directory rather than the file. Many editors save by rename.
    watcher: Option<RecommendedWatcher>,
    changed: Arc<AtomicBool>,
    next_read: Option<Instant>,
    reading: Option<Job<Option<Vec<u8>>>>,
    focused: Option<bool>,
}

impl Keybindings {
    pub(crate) fn open(profile: &Path, chords: &mut Chords) -> Self {
        let mut file = Self {
            profile: profile.to_owned(),
            legacy: chords.clone(),
            bytes: None,
            document: Default::default(),
            problem: None,
            editor: None,
            watcher: None,
            changed: Default::default(),
            next_read: None,
            reading: None,
            focused: None,
        };
        file.reload(chords);
        file
    }

    fn reload(&mut self, chords: &mut Chords) -> bool {
        self.reading = None;
        self.accept(read(&self.profile), chords)
    }

    fn accept(&mut self, input: io::Result<Option<Vec<u8>>>, chords: &mut Chords) -> bool {
        let bytes = match input {
            Ok(bytes) => bytes,
            Err(e) => {
                self.problem = Some(e.to_string());
                return false;
            }
        };
        if bytes == self.bytes && self.problem.is_none() && self.legacy.is_empty() {
            return false;
        }
        self.bytes = bytes;
        let result = match self.bytes.as_deref() {
            None if !self.legacy.is_empty() => {
                Document::initial(&self.legacy).and_then(|bytes| self.save(None, bytes, chords))
            }
            None => {
                self.install(Document::default(), chords);
                Ok(())
            }
            Some(bytes) => Document::parse(bytes).map(|doc| self.install(doc, chords)),
        };
        if let Err(e) = result {
            self.problem = Some(e);
            return false;
        }
        true
    }

    fn install(&mut self, mut doc: Document, chords: &mut Chords) {
        *chords = std::mem::take(&mut doc.chords);
        self.document = doc;
        self.problem = None;
        self.legacy.clear();
    }

    fn save(
        &mut self,
        prior: Option<&[u8]>,
        bytes: Vec<u8>,
        chords: &mut Chords,
    ) -> Result<(), String> {
        if bytes.len() > LIMIT {
            return Err("Keybindings must fit in 256 KiB.".into());
        }
        let validated = Document::parse(&bytes)?;
        write(&self.profile, prior, &bytes).map_err(|e| e.to_string())?;
        self.reading = None;
        self.bytes = Some(bytes);
        self.install(validated, chords);
        Ok(())
    }

    fn modify(
        &mut self,
        chords: &mut Chords,
        change: Option<(Command, Option<&[Chord]>)>,
    ) -> Result<(), String> {
        if self.problem.is_some() {
            return Err("Fix the keybindings file or reload it before changing shortcuts.".into());
        }
        let bytes = self.document.edited(change)?;
        let prior = self.bytes.clone();
        self.save(prior.as_deref(), bytes, chords)
    }

    fn watch(&mut self, ctx: &egui::Context) -> notify::Result<()> {
        let ctx = ctx.clone();
        let changed = self.changed.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if event.as_ref().is_ok_and(|e| {
                    e.kind.is_access()
                        || (!e.need_rescan()
                            && !e
                                .paths
                                .iter()
                                .any(|path| path.file_name().is_some_and(|name| name == NAME)))
                }) {
                    return;
                }
                changed.store(true, Ordering::Release);
                ctx.request_repaint();
            })?;
        watcher.watch(&self.profile, RecursiveMode::NonRecursive)?;
        self.watcher = Some(watcher);
        Ok(())
    }

    fn poll(&mut self, ctx: &egui::Context, chords: &mut Chords) -> bool {
        let focused = ctx.input(|i| i.focused);
        let previous = self.focused.replace(focused);
        let now = Instant::now();
        if previous.is_none() {
            let _ = self.watch(ctx);
            // A write between loading the profile and registering the watcher
            // may otherwise remain invisible for this entire launch.
            self.next_read = Some(now);
        }
        if self.changed.swap(false, Ordering::AcqRel) {
            self.next_read = Some(now + DEBOUNCE);
            self.reading = None;
        } else if focused && previous == Some(false) {
            self.next_read = Some(now);
        }
        let mut reloaded = false;
        if let Some(input) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            let old = self.problem.clone();
            reloaded = self.accept(input, chords);
            if self.problem != old && self.problem.is_some() {
                crate::toast::info(
                    ctx,
                    "Could not reload keybindings. See Settings → Shortcuts.",
                );
            }
        }
        if let Some(at) = self.next_read {
            if now >= at {
                self.next_read = None;
                let profile = self.profile.clone();
                self.reading = Some(Job::start(ctx, move || read(&profile)));
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if self.next_read.is_none() && self.reading.is_none() {
            let wait = self.watcher.as_ref().map_or(FALLBACK, |_| LOOK_EVERY);
            self.next_read = Some(now + wait);
            ctx.request_repaint_after(wait);
        }
        reloaded
    }
}

impl Desktop {
    pub(crate) fn poll_keybindings(&mut self, ctx: &egui::Context) {
        if self.follows_disk && self.keybindings.poll(ctx, &mut self.settings.shortcuts) {
            // Never apply the recording's previous row index to a new list.
            self.rebinding = None;
            self.taps = Default::default();
        }
    }

    pub(crate) fn update_shortcuts(&mut self, change: Option<(Command, Option<&[Chord]>)>) {
        self.rebinding = None;
        if let Err(error) = self
            .keybindings
            .modify(&mut self.settings.shortcuts, change)
        {
            self.error = Some(error);
        }
    }
}
