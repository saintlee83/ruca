//! Long-lived Windows read and upload receipts pin the file object.
//! After a verified save, close just the pins on the displaced original.
//! Some filesystems keep the backup linked until the last such handle
//! closes, even when a POSIX disposition request was accepted.
use super::{DENIED, Dir, Fault, File, Handle, pin};
use std::sync::{Arc, Mutex, Weak};

type Slot = Mutex<Option<Handle>>;
static PINS: Mutex<Vec<Weak<Slot>>> = Mutex::new(Vec::new());

pub(in crate::files) struct Pin(Arc<Slot>);

impl PartialEq<Handle> for Pin {
    fn eq(&self, current: &Handle) -> bool {
        self.0.lock().unwrap().as_ref() == Some(current)
    }
}

pub(in crate::files) fn hold(dir: &Dir, leaf: &str, file: &File) -> Result<Pin, Fault> {
    let held = Pin(Arc::new(Mutex::new(Some(pin(dir, leaf, file)?))));
    {
        let mut pins = PINS.lock().unwrap();
        pins.retain(|p| p.strong_count() != 0);
        pins.push(Arc::downgrade(&held.0));
    }
    // A publication racing registration must not leave an obsolete
    // handle pinned. Never hold the registry lock across a filesystem read.
    if held != pin(dir, leaf, file)? {
        return Err(DENIED);
    }
    Ok(held)
}

pub(in crate::files) fn retire(original: &Handle) {
    let mut closed = Vec::new();
    PINS.lock().unwrap().retain(|weak| {
        let Some(slot) = weak.upgrade() else {
            return false;
        };
        let mut pin = slot.lock().unwrap();
        if pin.as_ref() == Some(original) {
            closed.push(pin.take());
            return false;
        }
        true
    });
    drop(closed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retiring_an_original_invalidates_only_its_own_receipts() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        dir.write("old", "same")?;
        dir.write("other", "same")?;
        let old = dir.open("old")?;
        let other = dir.open("other")?;
        let original = pin(&dir, "old", &old).unwrap();
        let different = pin(&dir, "other", &other).unwrap();
        let read = hold(&dir, "old", &old).unwrap();
        let upload = hold(&dir, "old", &old).unwrap();
        let preserved = hold(&dir, "other", &other).unwrap();
        assert!(read == original && upload == original && preserved == different);
        retire(&original);
        assert!(read != original && upload != original && preserved == different);
        Ok(())
    }
}
