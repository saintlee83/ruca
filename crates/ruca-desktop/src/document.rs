mod encoding;
pub(crate) mod kept;
mod text;
mod writing;
use crate::image_decode::Revision;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use encoding::Format;
#[cfg(unix)]
use same_file::Handle;
use std::cell::Cell;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
pub(crate) use text::Text;

// Laying out a megabyte again after an edit takes about 50 ms in a debug build.
pub(crate) const MAX_BYTES: usize = 4 * 1024 * 1024;

#[cfg(unix)]
pub(crate) type FileIdentity = Handle;

// Windows cannot move a folder containing an open file, even when the file itself
// permits renames. Snapshot the file ID from the opened file between edits. Saving
// still pins the current file, checks its contents and rechecks the final path.
#[cfg(windows)]
#[derive(PartialEq)]
pub(crate) struct FileIdentity {
    volume: u64,
    index: u64,
    created: cap_std::time::SystemTime,
}

#[cfg(windows)]
impl FileIdentity {
    pub(crate) fn from_file(file: std::fs::File) -> io::Result<Self> {
        Self::read(&file)
    }

    fn read(file: &std::fs::File) -> io::Result<Self> {
        use cap_fs_ext::MetadataExt;
        let metadata = cap_std::fs::Metadata::from_file(file)?;
        Ok(Self {
            volume: metadata.dev(),
            index: metadata.ino(),
            created: metadata.created()?,
        })
    }
}

#[cfg(test)]
thread_local! {
    /// How often the text of a document was compared with the saved one.
    pub(crate) static COMPARES: Cell<usize> = const { Cell::new(0) };
}

/// Files that a test lets nobody read or write, as on a disk that falls silent just then.
#[cfg(all(test, unix))]
pub(crate) mod held {
    use std::{
        path::Path,
        sync::{Condvar, Mutex, PoisonError},
    };

    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(vec![]);
    static FREED: Condvar = Condvar::new();

    /// Tests run beside each other, so each has a name of its own.
    pub(crate) struct Held(&'static str);

    impl Held {
        pub fn new(name: &'static str) -> Self {
            NAMES.lock().unwrap().push(name);
            Self(name)
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
            names.retain(|name| *name != self.0);
            FREED.notify_all();
        }
    }

    pub(super) fn wait(path: &Path) {
        let held = |names: &mut Vec<&str>| names.iter().any(|name| Path::new(name) == path);
        drop(FREED.wait_while(NAMES.lock().unwrap(), held).unwrap());
    }
}

pub(crate) const DISK_CONFLICT: &str =
    "This file changed on disk since your edits. Use the banner to compare, reload, or overwrite.";

pub struct Document {
    pub path: PathBuf,
    /// Where its file really lies in the workspace, if a folder on the way to it is a link.
    pub(crate) real: Option<PathBuf>,
    pub text: Text,
    saved: Text,
    /// The stamps of both when they were last compared, and whether they were the same text.
    compared: Cell<([u64; 2], bool)>,
    /// Keep/Overwrite writes the draft's format, but checks the version
    /// actually reviewed, which may have a different encoding or line ending.
    format: Format,
    disk_format: Format,
    pub(crate) identity: Arc<FileIdentity>,
    /// The file on disk is no longer the one the edits started from: Orca's banner asks.
    pub stale: bool,
    /// Orca's Open anyway: text read past what it could decode, so never written back.
    pub read_only: bool,
    /// The state its file was in when it was read, unless it changed at that time.
    seen: Option<Seen>,
    /// A save that the window no longer waits for.
    writing: Option<writing::Writing>,
    /// The file that such a save replaced, till that was told.
    replaced: Option<Arc<FileIdentity>>,
    /// What the text that is kept of it goes by. A document read anew has another one.
    pub(crate) id: u64,
    /// The text of an earlier visit that it was opened with, until the keeper knows of it.
    pub(crate) kept: Option<Arc<kept::Kept>>,
    /// Its editor was not shown yet, and Undo there leads to what is on disk.
    pub(crate) undoes_to_disk: bool,
    /// Its edits were given up, and nobody has looked since whether its file is another one.
    pub(crate) given_up: bool,
}

#[derive(Clone, Copy)]
struct Seen {
    revision: Revision,
    /// When this state was first met, and whether the file was read again so much later that
    /// what is written from now on gets another state.
    since: Instant,
    sure: bool,
}

/// Two writes can carry the same time: some file systems count in steps of up to two seconds.
const SURE: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 3000 });

/// What it takes to look at a document's file, which is no work for the window's thread.
pub(crate) struct Look {
    pub path: PathBuf,
    /// The file of the document, by which the answer finds back to it.
    pub identity: Arc<FileIdentity>,
    read_only: bool,
    seen: Option<Seen>,
}

impl Look {
    /// The file as it is now, or none if it is still as it was, which nobody has to read for.
    pub(crate) fn run(&self, root: &Dir) -> Option<io::Result<Document>> {
        let sure = self.seen.filter(|seen| seen.sure);
        if sure.is_some_and(|seen| self.is_still(root, &seen).unwrap_or(false)) {
            return None;
        }
        let mut found = Document::open_as(root, self.path.clone(), self.read_only);
        if let Ok(fresh) = &mut found
            && let (Some(was), Some(now)) = (&self.seen, &mut fresh.seen)
            && was.revision == now.revision
            && fresh.identity == self.identity
        {
            now.sure = now.since.duration_since(was.since) >= SURE;
            now.since = was.since;
        }
        Some(found)
    }

    fn is_still(&self, root: &Dir, seen: &Seen) -> io::Result<bool> {
        let file = regular_file(root, &self.path, false)?;
        Ok(Revision::of(&file.metadata()?) == seen.revision
            && FileIdentity::from_file(file.into_std())? == *self.identity)
    }
}

pub(crate) fn regular_file(dir: &Dir, path: &Path, writable: bool) -> io::Result<File> {
    if !dir.symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Select a regular file to edit."));
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(writable)
        .follow(FollowSymlinks::No);
    // A FIFO substituted during open must never block the UI.
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = dir.open_with(path, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "This path no longer refers to a regular file.",
        ));
    }
    Ok(file)
}

fn read_bytes(file: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other(
            "This file exceeds the 4 MiB editor limit.",
        ));
    }
    Ok(bytes)
}

/// The bytes of a regular file no larger than `limit`, for a viewer.
pub fn read_file(root: &Dir, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    read_whole(&regular_file(root, path, false)?, limit)
}

fn read_whole(file: &File, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // A file known to be too large is not read for that.
    if file.metadata()?.len() <= limit as u64 {
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() <= limit {
            return Ok(bytes);
        }
    }
    Err(io::Error::other("This file is too large to show."))
}

impl Document {
    pub(crate) fn decode_original(bytes: &[u8]) -> io::Result<String> {
        Format::decode(bytes).map(|(text, _)| text)
    }

    pub fn open(root: &Dir, path: PathBuf) -> io::Result<Self> {
        Self::read(root, path, false, |file| Format::decode(&read_bytes(file)?))
    }

    /// Orca's Open anyway: a file the editor refused, up to 16 MiB, its bytes read as text
    /// as far as they go. It stays read-only: saving would change what could not be read.
    pub fn open_anyway(root: &Dir, path: PathBuf) -> io::Result<Self> {
        Self::read(root, path, true, |file| {
            let bytes = read_whole(file, 16 * 1024 * 1024)?;
            Ok(Format::decode(&bytes).unwrap_or_else(|_| {
                (
                    String::from_utf8_lossy(&bytes).replace('\0', "\u{2400}"),
                    Format::default(),
                )
            }))
        })
    }

    fn read(
        root: &Dir,
        path: PathBuf,
        read_only: bool,
        decode: impl FnOnce(&File) -> io::Result<(String, Format)>,
    ) -> io::Result<Self> {
        #[cfg(all(test, unix))]
        held::wait(&path);
        let file = regular_file(root, &path, false)?;
        let seen = Seen {
            since: Instant::now(),
            revision: Revision::of(&file.metadata()?),
            sure: false,
        };
        let (text, format) = decode(&file)?;
        // Written to meanwhile, it can be half of the old text and half of the new one.
        let whole = Revision::of(&file.metadata()?) == seen.revision;
        let text = Text::from(text);
        Ok(Self {
            real: root.canonicalize(&path).ok(),
            path,
            saved: text.clone(),
            text,
            compared: Cell::new(([0; 2], true)),
            format,
            disk_format: format,
            identity: Arc::new(FileIdentity::from_file(file.into_std())?),
            stale: false,
            read_only,
            seen: whole.then_some(seen),
            writing: None,
            replaced: None,
            id: kept::id(),
            kept: None,
            undoes_to_disk: false,
            given_up: false,
        })
    }

    pub(crate) fn look(&self) -> Look {
        Look {
            path: self.path.clone(),
            identity: self.identity.clone(),
            read_only: self.read_only,
            seen: self.seen,
        }
    }

    /// Takes in what a [`Look`] found. A document without edits follows the disk; one whose
    /// file is gone stays as it was.
    pub(crate) fn take_in(&mut self, found: Option<io::Result<Self>>) {
        let Some(found) = found else {
            self.stale = false;
            return;
        };
        // Without its disk, or its folder, nothing is known of the file.
        if found.as_ref().is_err_and(crate::reach::cut_off) {
            return;
        }
        let given_up = std::mem::take(&mut self.given_up);
        let same = found
            .as_ref()
            .is_ok_and(|fresh| self.read_only == fresh.read_only && self.same_disk(fresh));
        if self.dirty() {
            // Edits over a file that changed: Orca's banner asks what to keep.
            self.stale = !same;
        }
        match found {
            // A watcher echo must not invalidate a pending Undo on a freshly reloaded document
            // that has not actually changed.
            Ok(fresh) if same && !self.stale => self.seen = fresh.seen,
            Ok(mut fresh) if !self.dirty() => {
                if *fresh.text == *self.text {
                    // Another file with the same text, whose stamp others know it by.
                    std::mem::swap(&mut fresh.text, &mut self.text);
                    std::mem::swap(&mut fresh.saved, &mut self.saved);
                } else {
                    // Undo would bring what was given up over the newer text, without a question.
                    fresh.undoes_to_disk = given_up;
                }
                *self = fresh;
            }
            _ => {}
        }
    }

    /// Opens a file the way the user chose. One opened `anyway` is an ordinary document as
    /// soon as the editor can read it.
    pub fn open_as(root: &Dir, path: PathBuf, anyway: bool) -> io::Result<Self> {
        match Self::open(root, path.clone()) {
            Err(_) if anyway => Self::open_anyway(root, path),
            opened => opened,
        }
    }

    pub(crate) fn format_label(&self) -> String {
        let ending = if self.format.crlf {
            "CRLF"
        } else if self.text.contains('\r') {
            "Mixed"
        } else {
            "LF"
        };
        format!("{} · {ending}", self.format.name())
    }

    /// Two disk reads must agree on the file, its bytes and its line endings.
    pub(crate) fn same_disk(&self, other: &Self) -> bool {
        self.identity == other.identity
            && *self.saved == *other.saved
            && self.disk_format == other.disk_format
    }

    /// Keep the draft, using exactly the version that was reviewed as its
    /// new save precondition. Do not re-open a possibly newer file here.
    pub(crate) fn adopt_disk(&mut self, disk: Self) {
        self.disk_format = disk.disk_format;
        self.identity = disk.identity;
        self.saved = disk.saved;
        self.seen = disk.seen;
        self.stale = false;
    }

    pub fn discard(&mut self) {
        self.landed();
        self.text = self.saved.clone();
        self.format = self.disk_format;
        self.writing = None;
    }

    pub fn dirty(&self) -> bool {
        let stamps = [self.text.stamp(), self.saved.stamp()];
        let (compared, mut same) = self.compared.get();
        if compared != stamps {
            same = stamps[0] == stamps[1] || {
                #[cfg(test)]
                COMPARES.with(|count| count.set(count.get() + 1));
                *self.text == *self.saved
            };
            self.compared.set((stamps, same));
        }
        !same || self.format != self.disk_format
    }

    /// Orca's save options: a newline the text ends with, and the line endings it is written
    /// with, `Some(true)` for CRLF, `Some(false)` for LF, none for the file's own.
    pub fn prepare(&mut self, final_newline: bool, crlf: Option<bool>) {
        if final_newline && !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        if let Some(crlf) = crlf {
            self.format.crlf = crlf;
        }
    }

    /// Keep preparation transactional with respect to the draft. A formatter
    /// may take seconds, and a writer can also race the final locked check.
    pub(crate) fn save_prepared(
        &mut self,
        root: &Dir,
        workspace: &Path,
        final_newline: bool,
        crlf: Option<bool>,
        formatted: Option<String>,
    ) -> io::Result<()> {
        if formatted.is_some() {
            self.check_save(root, workspace)?;
        }
        let original = formatted.map(|text| std::mem::replace(&mut self.text, text.into()));
        let (before, ending) = (self.text.len(), self.format.crlf);
        if self.dirty() {
            self.prepare(final_newline, crlf);
        }
        if let Err(error) = self.save_in(root, workspace) {
            self.text.truncate(before);
            self.format.crlf = ending;
            if let Some(original) = original {
                self.text = original;
            }
            self.typed();
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    mod edits;
    mod looks;
    mod utf16;
    use super::*;
    use std::fs;

    #[test]
    fn edits_over_a_file_changed_on_disk_are_kept_and_then_written_over_it() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        fs::write(tmp.path().join("file"), "one\n")?;
        let mut doc = Document::open(&root, "file".into())?;
        doc.text = "mine\n".into();
        assert!(!doc.changed_on_disk(&root));
        fs::write(tmp.path().join("file"), "theirs\n")?;
        assert!(doc.changed_on_disk(&root));
        // Saved as it was, the edits would be refused; kept, they go over the new version.
        assert!(doc.save(&root).is_err());
        assert!(doc.stale);
        doc.adopt_disk(Document::open(&root, "file".into())?);
        assert!(doc.dirty() && !doc.stale);
        doc.save(&root)?;
        assert_eq!(fs::read_to_string(tmp.path().join("file"))?, "mine\n");
        Ok(())
    }

    #[test]
    fn a_disk_change_during_save_keeps_the_exact_unformatted_draft() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        root.write("file", "base")?;
        let mut doc = Document::open(&root, "file".into())?;
        doc.text = "draft".into();
        doc.check_save(&root, tmp.path())?;
        root.write("file", "later")?;
        for formatted in [None, Some("formatted".into())] {
            assert!(
                doc.save_prepared(&root, tmp.path(), true, Some(true), formatted)
                    .is_err()
            );
            assert_eq!(doc.text, "draft");
            assert!(!doc.format.crlf && doc.stale);
            assert_eq!(root.read_to_string("file")?, "later");
        }
        Ok(())
    }

    #[test]
    fn a_replacement_with_the_same_contents_is_still_a_different_file() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let path = tmp.path().join("file");
        fs::write(&path, "same")?;
        let mut doc = Document::open(&root, "file".into())?;
        doc.text.push('!');
        fs::rename(&path, tmp.path().join("old"))?;
        fs::write(&path, "same")?;
        assert!(doc.changed_on_disk(&root));
        assert!(doc.save(&root).is_err());
        assert_eq!(fs::read_to_string(&path)?, "same");
        assert!(doc.dirty());
        Ok(())
    }

    #[test]
    fn a_file_is_saved_in_other_line_endings_than_it_had() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let path = tmp.path().join("file");
        for (before, crlf, after) in [
            ("one\ntwo\n", true, "one\r\ntwo\r\nthree\r\n"),
            ("one\r\ntwo\r\n", false, "one\ntwo\nthree\n"),
        ] {
            fs::write(&path, before)?;
            let mut doc = Document::open(&root, "file".into())?;
            doc.text.push_str("three\n");
            doc.prepare(false, Some(crlf));
            // The file on disk is the one the edits started from, whatever is written next.
            assert!(!doc.changed_on_disk(&root));
            doc.save(&root)?;
            assert_eq!(fs::read_to_string(&path)?, after);
            assert!(!doc.changed_on_disk(&root));
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn consecutive_saves_track_the_installed_creation_time() -> io::Result<()> {
        use std::os::windows::fs::FileTimesExt;
        use std::time::{Duration, UNIX_EPOCH};

        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let path = tmp.path().join("file");
        fs::write(&path, "original")?;
        let created = |seconds| {
            let times = fs::FileTimes::new().set_created(UNIX_EPOCH + Duration::from_secs(seconds));
            fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_times(times)
        };
        // Make the original creation time distinct from any temporary file's timestamp.
        created(946_684_800)?;
        let mut doc = Document::open(&root, "file".into())?;
        for text in ["first", "second"] {
            doc.text = text.into();
            doc.save(&root)?;
            assert!(!doc.changed_on_disk(&root));
            assert_eq!(fs::read_to_string(&path)?, text);
        }

        // A change to creation time alone still invalidates an otherwise identical snapshot.
        created(978_307_200)?;
        doc.text.push('!');
        assert!(doc.changed_on_disk(&root));
        assert!(doc.save(&root).is_err());
        assert!(doc.dirty());
        assert_eq!(fs::read_to_string(&path)?, "second");
        Ok(())
    }

    #[test]
    fn a_save_can_end_with_a_newline_in_the_line_endings_chosen() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        fs::write(tmp.path().join("file"), "one")?;
        let mut doc = Document::open(&root, "file".into())?;
        doc.text = "one\ntwo".into();
        doc.prepare(true, Some(true));
        doc.save(&root)?;
        assert_eq!(
            fs::read_to_string(tmp.path().join("file"))?,
            "one\r\ntwo\r\n"
        );
        Ok(())
    }

    #[test]
    fn save_preserves_crlf_mode_and_detects_stale_snapshots() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let path = tmp.path().join("file");
        fs::write(&path, "one\r\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        xattr::set(&path, "user.orca-editor-test", b"preserve-me")?;
        let mut doc = Document::open(&root, "file".into())?;
        let mut second = Document::open(&root, "file".into())?;
        doc.text.push_str("둘\n");
        doc.save(&root)?;
        assert_eq!(fs::read(&path)?, "one\r\n둘\r\n".as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o750);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(
            xattr::get(&path, "user.orca-editor-test")?.as_deref(),
            Some(b"preserve-me".as_slice())
        );
        second.text.push('!');
        assert!(second.save(&root).is_err());
        assert!(second.dirty());
        doc.text.push('!');
        fs::write(&path, "external edit")?;
        assert!(doc.save(&root).is_err());
        assert_eq!(fs::read_to_string(&path)?, "external edit");
        fs::write(&path, vec![b'x'; MAX_BYTES + 1])?;
        assert!(Document::open(&root, "file".into()).is_err());
        fs::write(&path, [0])?;
        assert!(Document::open(&root, "file".into()).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_substituted_symlink_and_its_target_intact() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        root.write("file", "original")?;
        let mut doc = Document::open(&root, "file".into())?;
        doc.text.push('!');
        root.rename("file", &root, "other")?;
        std::os::unix::fs::symlink("other", tmp.path().join("file"))?;
        assert!(doc.save(&root).is_err());
        assert!(root.symlink_metadata("file")?.is_symlink());
        assert_eq!(root.read_to_string("other")?, "original");
        Ok(())
    }
}
