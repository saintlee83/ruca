use super::*;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardTypeString,
    NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSString, ns_string};

#[cfg(not(test))]
pub(super) fn generation() -> isize {
    objc2::rc::autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount())
}

struct Claim {
    generation: isize,
    marker: String,
}

impl Claim {
    fn clear(&self, board: &NSPasteboard) {
        // Inspect only our own random type. No text from a later copy is read.
        let marker = NSArray::from_retained_slice(&[NSString::from_str(&self.marker)]);
        if board.changeCount() == self.generation
            && board.availableTypeFromArray(&marker).is_some()
            && board.changeCount() == self.generation
        {
            board.clearContents();
        }
    }
}

fn write(board: &NSPasteboard, key: &str, before: isize) -> io::Result<Claim> {
    let marker = format!("app.ruca.clipboard.lease-{}", ruca_sessions::Uuid::new_v4());
    let item = NSPasteboardItem::new();
    let empty = ns_string!("");
    // SAFETY: the constant is present on all supported versions.
    let plain = unsafe { NSPasteboardTypeString };
    if !item.setString_forType(empty, ns_string!("org.nspasteboard.ConcealedType"))
        || !item.setString_forType(empty, ns_string!("org.nspasteboard.TransientType"))
        || !item.setString_forType(empty, &NSString::from_str(&marker))
        || !item.setString_forType(&NSString::from_str(key), plain)
        || board.changeCount() != before
    {
        return Err(io::Error::other(REFUSED));
    }
    let objects =
        NSArray::from_retained_slice(&[ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            item,
        )]);
    let lease =
        board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if board.changeCount() != lease || !board.writeObjects(&objects) {
        return Err(io::Error::other(REFUSED));
    }
    Ok(Claim {
        generation: board.changeCount(),
        marker,
    })
}

#[cfg(not(test))]
pub(super) fn publish(key: Zeroizing<String>, ticket: &Ticket, before: isize) -> io::Result<()> {
    ticket.still_wanted()?;
    let copied =
        objc2::rc::autoreleasepool(|_| write(&NSPasteboard::generalPasteboard(), &key, before))?;
    drop(key);
    let until = ticket.published();
    while !ticket.over(until, Duration::from_millis(500)) {
        if generation() != copied.generation {
            return Ok(());
        }
    }
    objc2::rc::autoreleasepool(|_| copied.clear(&NSPasteboard::generalPasteboard()));
    Ok(())
}

#[cfg(test)]
#[test]
fn expiry_clears_only_the_item_on_its_own_private_pasteboard() -> io::Result<()> {
    let board = NSPasteboard::pasteboardWithUniqueName();
    let result = (|| {
        let claim = write(&board, "sample", board.changeCount())?;
        let generation = claim.generation;
        claim.clear(&board);
        assert_ne!(generation, board.changeCount());
        assert!(write(&board, "sample", generation).is_err());
        let old = write(&board, "sample", board.changeCount())?;
        let new = write(&board, "sample", board.changeCount())?;
        old.clear(&board);
        assert_eq!(new.generation, board.changeCount());
        new.clear(&board);
        assert_ne!(new.generation, board.changeCount());
        Ok(())
    })();
    // SAFETY: this unique test board has no users left.
    unsafe { objc2::msg_send![&board, releaseGlobally] }
    result
}
