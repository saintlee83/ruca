//! The files of tabs from an earlier visit. A worker reads them; one in view is not waited for.
//! A file that cannot be opened keeps its tab, and opens once it is back.

use super::{Explorer, MAX_DOCUMENTS, moved};
use crate::{
    document::{Document, MAX_BYTES, kept::Kept},
    job::Job,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// How much text one read brings back: a few of the largest documents.
const READ_BYTES: usize = 4 * MAX_BYTES;

/// None is one that it did not come to.
type Answer = Vec<(PathBuf, Option<io::Result<Document>>)>;

#[derive(Default)]
pub(super) struct Expected {
    files: Vec<File>,
    reading: Option<Job<Answer>>,
}

struct File {
    path: PathBuf,
    /// To be read, or changed since the worker began.
    due: bool,
    /// Why it could not be opened.
    failed: Option<String>,
    /// The unsaved text of an earlier visit, which opens over what is on disk.
    kept: Option<Arc<Kept>>,
}

pub(super) const FULL: &str = "Close an editor tab before opening another file.";

impl Explorer {
    /// Opens the file of a tab beside the frames.
    pub(crate) fn expect(&mut self, path: PathBuf) {
        if self.documents.iter().any(|doc| doc.path == path) {
            return;
        }
        match self.expected.files.iter_mut().find(|f| f.path == path) {
            Some(file) => file.due = true,
            None => self.expected.files.push(File {
                path,
                due: true,
                failed: None,
                kept: None,
            }),
        }
    }

    /// The same with unsaved text that was kept of it. The first one of a file is taken.
    pub(crate) fn expect_kept(&mut self, path: PathBuf, kept: Arc<Kept>) {
        self.expect(path.clone());
        if let Some(file) = self.expected.files.iter_mut().find(|f| f.path == path) {
            file.kept.get_or_insert(kept);
        }
    }

    /// Whether unsaved text of a file at or under `path` waits to be opened.
    pub(super) fn waits_unsaved(&self, path: &Path) -> bool {
        let mut files = self.expected.files.iter();
        files.any(|file| file.kept.is_some() && file.path.starts_with(path))
    }

    /// Whether a tab stands for a file that is not open, or not yet.
    pub(crate) fn expects(&self, path: &Path) -> bool {
        self.expected.files.iter().any(|file| file.path == path)
    }

    pub(crate) fn why_not_open(&self, path: &Path) -> Option<&str> {
        let mut files = self.expected.files.iter();
        files.find(|file| file.path == path)?.failed.as_deref()
    }

    /// Whether no other file can be opened.
    pub(crate) fn full(&self) -> bool {
        self.documents.len() + self.expected.files.len() >= MAX_DOCUMENTS
    }

    pub(super) fn expected_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.expected.files.iter().map(|file| &file.path)
    }

    pub(super) fn expected_moved(&mut self, from: &Path, to: &Path) {
        for file in &mut self.expected.files {
            if let Some(path) = moved(&file.path, from, to) {
                // An answer about the old path does not find it any more.
                (file.path, file.due) = (path, true);
            }
        }
    }

    /// Whether it was expected.
    pub(super) fn expect_no_more(&mut self, gone: impl Fn(&Path) -> bool) -> bool {
        let before = self.expected.files.len();
        self.expected.files.retain(|file| !gone(&file.path));
        before != self.expected.files.len()
    }

    /// Something in the workspace changed.
    pub(super) fn expect_again(&mut self) {
        for file in &mut self.expected.files {
            file.due = true;
        }
    }

    /// Takes in what a worker read, then has it read what is due.
    pub(crate) fn poll_expected(&mut self, ctx: &eframe::egui::Context) {
        if let Some(answer) = self.expected.reading.as_ref().and_then(Job::poll) {
            self.expected.reading = None;
            // A worker that died reads again after the next change.
            self.arrived(answer.unwrap_or_default());
        }
        if self.expected.reading.is_some() {
            return;
        }
        let files = self.expected.files.iter_mut();
        let due = files.filter_map(|f| std::mem::take(&mut f.due).then(|| f.path.clone()));
        let due: Vec<_> = due.collect();
        if due.is_empty() {
            return;
        }
        let root = Arc::downgrade(&self.root);
        self.expected.reading = Some(Job::start(ctx, move || {
            let mut bytes = 0;
            let read = due.into_iter().map(|path| {
                let root = root.upgrade().filter(|_| bytes < READ_BYTES);
                let doc = root.map(|root| Document::open_as(&root, path.clone(), false));
                if let Some(Ok(doc)) = &doc {
                    bytes += doc.text.len();
                }
                (path, doc)
            });
            Ok(read.collect())
        }));
    }

    pub(super) fn end_expected(&mut self) {
        let reading = self.expected.reading.as_ref();
        if let Some(answer) = reading.and_then(|job| job.settle(std::time::Duration::from_secs(2)))
        {
            self.expected.reading = None;
            self.arrived(answer.unwrap_or_default());
        }
    }

    fn arrived(&mut self, answer: Answer) {
        for (path, found) in answer {
            // Closed, renamed or opened meanwhile.
            let Some(at) = self.expected.files.iter().position(|f| f.path == path) else {
                continue;
            };
            match found {
                None => self.expected.files[at].due = true,
                Some(found) => self.take_expected(at, found),
            }
        }
    }

    fn take_expected(&mut self, at: usize, found: io::Result<Document>) {
        match self.with_kept(at, found) {
            Ok(_) if self.documents.len() >= MAX_DOCUMENTS => {
                self.expected.files[at].failed = Some(FULL.into());
            }
            Ok(doc) => {
                self.expected.files.remove(at);
                self.documents.push(doc);
            }
            Err(e) => self.expected.files[at].failed = Some(e.to_string()),
        }
    }

    /// What was read of a file as it is by now, with the text that was kept of it.
    fn with_kept(&self, at: usize, found: io::Result<Document>) -> io::Result<Document> {
        let file = &self.expected.files[at];
        let found = found.map(|mut doc| {
            if file.due {
                doc.take_in(doc.look().run(&self.root));
            }
            doc
        });
        match &file.kept {
            // One that changed since it was read can be there again: it is read once more.
            Some(kept) if found.is_ok() || !file.due => {
                Document::restored(found, &file.path, kept, &self.root)
            }
            _ => found,
        }
    }

    /// The document of a file that waits, once the user opens it another way.
    pub(super) fn take_waiting(
        &mut self,
        path: &Path,
        anyway: bool,
    ) -> Option<io::Result<Document>> {
        let mut files = self.expected.files.iter();
        let at = files.position(|file| file.path == path)?;
        let file = &mut self.expected.files[at];
        // It is read now.
        let due = std::mem::take(&mut file.due);
        let anyway = anyway && file.kept.is_none();
        let found = Document::open_as(&self.root, path.to_owned(), anyway);
        let doc = self.with_kept(at, found);
        if doc.is_ok() {
            self.expected.files.remove(at);
        } else {
            self.expected.files[at].due = due;
        }
        Some(doc)
    }

    /// Opens a file that comes in view before the worker had it. One that failed waits for the
    /// next change.
    pub(crate) fn open_expected(&mut self, path: &Path) {
        let mut files = self.expected.files.iter();
        if let Some(at) = files.position(|f| f.path == path && f.failed.is_none()) {
            self.expected.files[at].due = false;
            let found = Document::open_as(&self.root, path.to_owned(), false);
            self.take_expected(at, found);
        }
    }

    pub(crate) fn open_all_expected(&mut self) {
        for path in self.expected_paths().cloned().collect::<Vec<_>>() {
            self.open_expected(&path);
        }
    }
}

#[cfg(test)]
mod tests;
