//! A short-lived owner, dedicated to this copy. Disconnecting that owner
//! cannot erase a later selection, even one with the very same text.
use super::*;
mod wayland;
mod x11;

const HINT: &str = "x-kde-passwordManagerHint";
const HIDDEN: &[u8] = b"secret";
const TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];

pub(super) fn publish(key: Zeroizing<String>, ticket: &Ticket) -> io::Result<()> {
    if egui_winit::clipboard::uses_wayland(&ticket.ctx) {
        wayland::publish(key, ticket)
    } else {
        x11::publish(key, ticket)
    }
}
