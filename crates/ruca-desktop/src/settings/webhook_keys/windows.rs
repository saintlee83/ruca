use super::*;
use clipboard_win::{Clipboard, raw};
use std::num::NonZeroU32;

pub(super) fn publish(
    key: Zeroizing<String>,
    ticket: &Ticket,
    before: Option<NonZeroU32>,
) -> io::Result<()> {
    let refused = || io::Error::other(REFUSED);
    let skip =
        raw::register_format("ExcludeClipboardContentFromMonitorProcessing").ok_or_else(refused)?;
    let generation = {
        let _lock = Clipboard::new_attempts(3).map_err(|_| refused())?;
        if before.is_none() || before != raw::seq_num() {
            return Err(refused());
        }
        ticket.still_wanted()?;
        raw::set_string(&key).map_err(|_| refused())?;
        drop(key);
        if raw::set_without_clear(skip.get(), &[0; 4]).is_err() {
            let _ = raw::empty();
            return Err(refused());
        }
        let Some(sequence) = raw::seq_num() else {
            let _ = raw::empty();
            return Err(refused());
        };
        sequence
    };
    let until = ticket.published();
    while !ticket.over(until, Duration::from_millis(250)) {
        if raw::seq_num().is_some_and(|n| n != generation) {
            return Ok(());
        }
    }
    // Check and clear under the same lock. The sequence alone is enough:
    // there is never a reason to read the user's clipboard text.
    for _ in 0..100 {
        if let Ok(_lock) = Clipboard::new_attempts(3) {
            if raw::seq_num() == Some(generation) {
                raw::empty().map_err(|_| refused())?;
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(refused())
}
