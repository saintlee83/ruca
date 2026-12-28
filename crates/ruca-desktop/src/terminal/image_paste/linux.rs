//! One selection per explicit paste. No long-lived clipboard connection.
//! Keep the original offer/owner until the transfer is complete.
mod wayland;
mod x11;

use super::{MAX_BYTES, Reader, files::listed, has_picture};
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

const OFFER_TIMEOUT: Duration = Duration::from_millis(400);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(4);

pub(super) fn offer(ctx: &crate::egui::Context) -> io::Result<Option<Reader>> {
    let wayland = egui_winit::clipboard::uses_wayland(ctx);
    Ok(probe(move || discover(wayland, select))?.flatten())
}

/// The picture that was copied with a text, unless it only shows that text.
pub(super) fn beside(ctx: &crate::egui::Context) -> io::Result<Option<Reader>> {
    let wayland = egui_winit::clipboard::uses_wayland(ctx);
    let look = move || {
        let Some(read) = discover(wayland, picture)? else {
            return Ok(None);
        };
        let rich = discover(wayland, rich)?.map(|read| read()).transpose()?;
        let worth = rich.is_none_or(|rich| has_picture(&rich));
        Ok(worth.then_some(read))
    };
    Ok(probe(look)?.flatten())
}

/// The page or the document that a text was copied from.
pub(super) fn html(ctx: &crate::egui::Context) -> Option<Vec<u8>> {
    let wayland = egui_winit::clipboard::uses_wayland(ctx);
    let read = move || discover(wayland, page)?.map(|read| read()).transpose();
    // Without it the words are pasted alone.
    probe(read).ok()??
}

/// The files that were copied in a file manager. Its text for them is a list of paths or of
/// addresses, so no other text is worth asking the display server for.
pub(super) fn files(ctx: &crate::egui::Context, text: &str) -> Vec<PathBuf> {
    if !(text.is_empty() || text.starts_with('/') || text.starts_with("file:")) {
        return Vec::new();
    }
    let wayland = egui_winit::clipboard::uses_wayland(ctx);
    let read = move || match discover(wayland, list)? {
        Some(read) => Ok(listed(&read()?).unwrap_or_default()),
        None => Ok(Vec::new()),
    };
    // Without them the text is pasted.
    probe(read).ok().flatten().unwrap_or_default()
}

/// What `work` finds out from the display server, if it does so in time.
fn probe<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    // Only the metadata handshake and a list of files run before the next input
    // event. A stalled display server cannot block this window indefinitely or pile
    // up probes. Without a known image offer let the native text path run.
    static PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("clipboard-targets".into())
        .spawn(move || {
            if let Ok(probe) = PROBE.try_lock() {
                let found = work();
                // The next probe can follow at once.
                drop(probe);
                let _ = send.send(found);
            }
        })?;
    match recv.recv_timeout(OFFER_TIMEOUT) {
        Ok(Ok(found)) => Ok(Some(found)),
        Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        _ => Ok(None),
    }
}

/// Picks one of the types that are offered.
type Pick = fn(&[String]) -> Option<usize>;

fn discover(wayland: bool, pick: Pick) -> io::Result<Option<Reader>> {
    if wayland && std::env::var_os("WAYLAND_SOCKET").is_none() {
        match wayland::offer(pick) {
            // A compositor may not offer data control. XWayland can still
            // expose the selection through its regular clipboard bridge.
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            result => return result,
        }
    }
    if std::env::var_os("DISPLAY").is_some() {
        x11::offer(pick)
    } else {
        Ok(None)
    }
}

fn select(types: &[String]) -> Option<usize> {
    if types.iter().any(|mime| {
        let base = mime.split(';').next().unwrap_or("").trim();
        [
            "text/plain",
            "text/uri-list",
            "UTF8_STRING",
            "TEXT",
            "COMPOUND_TEXT",
            "STRING",
        ]
        .iter()
        .any(|text| base.eq_ignore_ascii_case(text))
    }) {
        return None;
    }
    picture(types)
}

/// The first of `accepted` that is offered.
fn first(types: &[String], accepted: &[&str]) -> Option<usize> {
    let mut accepted = accepted.iter();
    accepted.find_map(|accepted| {
        let mut types = types.iter();
        types.position(|mime| mime.eq_ignore_ascii_case(accepted))
    })
}

/// Files can have a picture of the first one with them.
fn picture(types: &[String]) -> Option<usize> {
    if list(types).is_some() {
        return None;
    }
    let pictures = ["image/png", "image/jpeg", "image/tiff", "image/bmp"];
    first(types, &pictures)
}

fn rich(types: &[String]) -> Option<usize> {
    first(types, &["text/html", "text/rtf", "application/rtf"])
}

fn page(types: &[String]) -> Option<usize> {
    first(types, &["text/html", "text/html;charset=utf-8"])
}

fn list(types: &[String]) -> Option<usize> {
    first(types, &["text/uri-list", "x-special/gnome-copied-files"])
}

fn append(out: &mut Vec<u8>, chunk: &[u8]) -> io::Result<()> {
    if out.len().saturating_add(chunk.len()) > MAX_BYTES {
        return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
    }
    out.extend_from_slice(chunk);
    Ok(())
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "The clipboard changed during paste. Try again.",
    )
}
fn expired() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Clipboard transfer timed out.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_offers_give_precedence_to_text_and_never_guess_other_formats() {
        let _native_signature: fn(&crate::egui::Context) -> io::Result<Option<Reader>> = offer;
        let _files: fn(&crate::egui::Context, &str) -> Vec<PathBuf> = files;
        for text in [
            "UTF8_STRING",
            "STRING",
            "text/plain;charset=utf-8",
            "TeXt/PLAIN",
            "text/uri-list",
        ] {
            assert_eq!(select(&["image/png".into(), text.into()]), None);
        }
        let _beside: fn(&crate::egui::Context) -> io::Result<Option<Reader>> = beside;
        let _html: fn(&crate::egui::Context) -> Option<Vec<u8>> = html;
        let sheet = ["UTF8_STRING", "text/html", "image/png"].map(String::from);
        assert_eq!((picture(&sheet), rich(&sheet)), (Some(2), Some(1)));
        assert_eq!((page(&sheet), page(&sheet[..1])), (Some(1), None));
        let files = ["text/uri-list", "image/png"].map(String::from);
        assert_eq!((picture(&files), rich(&files)), (None, None));
        assert_eq!(select(&["image/jpeg".into(), "image/png".into()]), Some(1));
        assert_eq!(select(&["image/tiff".into()]), Some(0));
        assert_eq!(select(&["text/html".into(), "image/svg+xml".into()]), None);
        assert_eq!(select(&[]), None);
        let types = [
            "UTF8_STRING",
            "x-special/gnome-copied-files",
            "text/uri-list",
        ];
        let types = types.map(String::from);
        assert_eq!(list(&types), Some(2));
        assert_eq!(list(&types[..2]), Some(1));
        assert_eq!(list(&["text/plain".into()]), None);
    }
}
