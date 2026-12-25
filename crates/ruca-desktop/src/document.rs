mod encoding;
use crate::image_decode::Revision;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use encoding::Format;
use same_file::Handle;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

pub(crate) const DISK_CONFLICT: &str =
    "This file changed on disk since your edits. Use the banner to compare, reload, or overwrite.";

pub struct Document {
    pub path: PathBuf,
    pub text: String,
    saved: String,
    /// Keep/Overwrite writes the draft's format, but checks the version
    /// actually reviewed, which may have a different encoding or line ending.
    format: Format,
    disk_format: Format,
    pub(crate) identity: Arc<FileIdentity>,
    /// The file on disk is no longer the one the edits started from: Orca's banner asks.
    pub stale: bool,
    /// Orca's Open anyway: text read past what it could decode, so never written back.
    pub read_only: bool,
    /// The state of a file opened anyway when it was read.
    revision: Option<Revision>,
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
    let file = regular_file(root, path, false)?;
    let mut bytes = Vec::new();
    // A preview asks again on every frame: a file known to be too large is not read for it.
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
        let file = regular_file(root, &path, false)?;
        let (text, format) = Format::decode(&read_bytes(&file)?)?;
        let identity = FileIdentity::from_file(file.into_std())?;
        Ok(Self {
            path,
            saved: text.clone(),
            text,
            format,
            disk_format: format,
            identity: Arc::new(identity),
            stale: false,
            read_only: false,
            revision: None,
        })
    }

    /// Orca's Open anyway: a file the editor refused, up to 16 MiB, its bytes read as text
    /// as far as they go. It stays read-only: saving would change what could not be read.
    pub fn open_anyway(root: &Dir, path: PathBuf) -> io::Result<Self> {
        let revision = Revision::read(root, &path);
        let bytes = read_file(root, &path, 16 * 1024 * 1024)?;
        let (text, format) = Format::decode(&bytes).unwrap_or_else(|_| {
            (
                String::from_utf8_lossy(&bytes).replace('\0', "\u{2400}"),
                Format::default(),
            )
        });
        let file = regular_file(root, &path, false)?;
        Ok(Self {
            path,
            saved: text.clone(),
            text,
            format,
            disk_format: format,
            identity: Arc::new(FileIdentity::from_file(file.into_std())?),
            stale: false,
            read_only: true,
            revision,
        })
    }

    /// Whether this is a file opened anyway that nobody wrote since. Decoding one can take half
    /// a second, too long to repeat for every change elsewhere in the workspace.
    pub(crate) fn untouched(&self, root: &Dir) -> bool {
        self.revision.is_some() && self.revision == Revision::read(root, &self.path)
    }

    /// Opens a file the way the user chose. One opened `anyway` is an ordinary document as
    /// soon as the editor can read it.
    pub fn open_as(root: &Dir, path: PathBuf, anyway: bool) -> io::Result<Self> {
        match Self::open(root, path.clone()) {
            Err(_) if anyway => Self::open_anyway(root, path),
            opened => opened,
        }
    }

    /// Whether the file on disk is no longer the one the edits started from: another file
    /// in its place, other text in it, or none.
    pub fn changed_on_disk(&self, root: &Dir) -> bool {
        let Ok(file) = regular_file(root, &self.path, false) else {
            return true;
        };
        !self.matches_bytes(&file).unwrap_or(false)
            || FileIdentity::from_file(file.into_std())
                .map_or(true, |handle| handle != *self.identity)
    }

    /// Compare the serialized bytes, including the BOM, even if both files
    /// decode to the same editor text. The locked save checks these again.
    fn matches_bytes(&self, file: impl Read) -> io::Result<bool> {
        Ok(read_bytes(file)? == self.disk_format.encode(&self.saved)?.as_ref())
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
            && self.saved == other.saved
            && self.disk_format == other.disk_format
    }

    /// Keep the draft, using exactly the version that was reviewed as its
    /// new save precondition. Do not re-open a possibly newer file here.
    pub(crate) fn adopt_disk(&mut self, disk: Self) {
        self.disk_format = disk.disk_format;
        self.identity = disk.identity;
        self.saved = disk.saved;
        self.stale = false;
    }

    /// Check before formatting or adding a final newline can change a draft.
    /// The write itself still checks again under the file lock.
    pub(crate) fn check_save(&mut self, root: &Dir) -> io::Result<()> {
        if self.dirty() && (self.stale || self.changed_on_disk(root)) {
            self.stale = true;
            return Err(io::Error::other(DISK_CONFLICT));
        }
        Ok(())
    }

    pub fn discard(&mut self) {
        self.text.clone_from(&self.saved);
        self.format = self.disk_format;
    }

    pub fn dirty(&self) -> bool {
        self.text != self.saved || self.format != self.disk_format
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
        final_newline: bool,
        crlf: Option<bool>,
        formatted: Option<String>,
    ) -> io::Result<()> {
        if formatted.is_some() {
            self.check_save(root)?;
        }
        let original = formatted.map(|text| std::mem::replace(&mut self.text, text));
        let (before, ending) = (self.text.len(), self.format.crlf);
        if self.dirty() {
            self.prepare(final_newline, crlf);
        }
        if let Err(error) = self.save(root) {
            self.text.truncate(before);
            self.format.crlf = ending;
            if let Some(original) = original {
                self.text = original;
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn save(&mut self, root: &Dir) -> io::Result<()> {
        let result = self.write_checked(root);
        if result.is_err() && self.dirty() && self.changed_on_disk(root) {
            self.stale = true;
        }
        result
    }

    fn write_checked(&mut self, root: &Dir) -> io::Result<()> {
        if !self.dirty() {
            return Ok(());
        }
        if self.read_only {
            return Err(io::Error::other(
                "This file was opened anyway: it is kept as it is on disk.",
            ));
        }
        let bytes = self.format.encode(&self.text)?;

        let parent = match self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(path) => root.open_dir(path)?,
            None => root.try_clone()?,
        };
        let name = self
            .path
            .file_name()
            .ok_or_else(|| io::Error::other("Missing filename."))?;
        let file = regular_file(&parent, Path::new(name), true)?;
        let permissions = file.metadata()?.permissions();
        if permissions.readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This file is read-only.",
            ));
        }
        let current = Handle::from_file(file.into_std())?;
        let conflict = || io::Error::other(DISK_CONFLICT);
        #[cfg(windows)]
        let same = FileIdentity::read(current.as_file())? == *self.identity;
        #[cfg(unix)]
        let same = current == *self.identity;
        if !same {
            return Err(conflict());
        }
        // A lock can outlive its holder for a moment: a process spawned elsewhere in the app
        // between fork and exec carries the descriptor with it. A busy lock is tried again.
        let mut tries = 0;
        loop {
            match current.as_file().try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(io::Error::from(e)),
            }
        }
        let mut replacement = cap_tempfile::TempFile::new(&parent)?;
        crate::file_metadata::preserve(current.as_file(), replacement.as_file())?;
        replacement.write_all(&bytes)?;
        replacement.as_file().sync_all()?;
        let staged = replacement.as_file().try_clone()?.into_std();
        #[cfg(unix)]
        let identity = FileIdentity::from_file(staged)?;
        if !self.matches_bytes(current.as_file())? {
            return Err(conflict());
        }
        let final_path = regular_file(&parent, Path::new(name), false)?;
        if Handle::from_file(final_path.into_std())? != current {
            return Err(conflict());
        }
        replacement.replace(name)?;
        // Windows can tunnel the destination's creation time onto the replacement.
        // Read the installed identity from the staged handle, never a fresh path lookup.
        #[cfg(windows)]
        let identity = FileIdentity::from_file(staged).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("File saved, but its identity could not be verified. Reload before saving again. {error}"),
            )
        })?;
        self.identity = Arc::new(identity);
        self.disk_format = self.format;
        self.saved.clone_from(&self.text);
        self.stale = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
        doc.check_save(&root)?;
        root.write("file", "later")?;
        for formatted in [None, Some("formatted".into())] {
            assert!(
                doc.save_prepared(&root, true, Some(true), formatted)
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
