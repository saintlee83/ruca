//! Publish real file references for other applications. Paste in the tree is
//! scoped to files selected here. Never interpret arbitrary clipboard text as a path.
use std::{io, path::PathBuf};

#[derive(Default)]
pub(super) struct Board {
    #[cfg(not(test))]
    clipboard: Option<arboard::Clipboard>,
    #[cfg(all(not(test), any(target_os = "macos", windows)))]
    version: Option<u64>,
    #[cfg(test)]
    pub files: Vec<PathBuf>,
    #[cfg(test)]
    pub unavailable: bool,
}

#[cfg(all(not(test), target_os = "macos"))]
fn version() -> Option<u64> {
    Some(objc2_app_kit::NSPasteboard::generalPasteboard().changeCount() as u64)
}

#[cfg(all(not(test), windows))]
fn version() -> Option<u64> {
    clipboard_win::seq_num().map(|n| u64::from(n.get()))
}

impl Board {
    // Check at the start and end of an explicit folder copy only. Never
    // publish a delayed result over a newer system clipboard generation.
    pub fn generation(&self) -> Option<u64> {
        #[cfg(test)]
        {
            Some(crate::egui::Id::new(&self.files).value())
        }
        #[cfg(all(not(test), any(target_os = "macos", windows)))]
        {
            version()
        }
        #[cfg(all(not(test), not(any(target_os = "macos", windows))))]
        {
            None
        }
    }

    #[cfg(not(test))]
    pub fn publish(&mut self, files: &[PathBuf]) -> io::Result<()> {
        let fail = |e: arboard::Error| {
            io::Error::other(format!("Could not copy files to the clipboard: {e}"))
        };
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            slot => slot.insert(arboard::Clipboard::new().map_err(fail)?),
        };
        clipboard.set().file_list(files).map_err(fail)?;
        #[cfg(any(target_os = "macos", windows))]
        {
            self.version = version();
        }
        Ok(())
    }

    #[cfg(not(test))]
    pub fn current(&mut self, _files: &[PathBuf]) -> bool {
        #[cfg(any(target_os = "macos", windows))]
        {
            self.version.is_some() && self.version == version()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            self.clipboard
                .as_mut()
                .is_some_and(|board| board.get().file_list().is_ok_and(|files| files == _files))
        }
    }

    // The harness must not read or modify the desktop clipboard.
    #[cfg(test)]
    pub fn publish(&mut self, files: &[PathBuf]) -> io::Result<()> {
        if self.unavailable {
            return Err(io::Error::other("Clipboard unavailable"));
        }
        self.files = files.to_vec();
        Ok(())
    }

    #[cfg(test)]
    pub fn current(&mut self, files: &[PathBuf]) -> bool {
        self.files == files
    }
}
