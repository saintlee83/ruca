//! Reserve the image's actual draft position before a lazy transfer starts.
//! The receiver lives in that chip, including while the draft is parked.
use super::{Draft, File, Gallery, Job, Load, Pictures, Ready, data, egui};
use crate::{terminal::image_paste, toast};
use egui::{Id, Ui};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) struct Reservation {
    /// Where it was pasted. None once it moved to another message box, which takes it as its own.
    pub(super) owner: Option<Id>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// The picture that this frame's paste brings, beside its words or instead of any. It is not for
/// `field` if there is one without a request.
pub(in crate::chat) fn pasted(ui: &Ui, field: Id, owner: Id) -> Option<Option<image_paste::Claim>> {
    let beside = image_paste::beside_request(ui.ctx(), field, owner);
    let marker = |e: &egui::Event| matches!(e, egui::Event::Paste(s) if s.is_empty());
    let alone = || ui.input(|i| i.events.iter().any(marker));
    (beside.is_some() || alone())
        .then(|| beside.or_else(|| image_paste::chat_request(ui.ctx(), field, owner)))
}

/// What reads the picture of an accepted paste. A failure is told by reading it.
pub(in crate::chat) fn reader(
    ctx: &egui::Context,
    request: impl FnOnce() -> io::Result<Option<image_paste::Reader>>,
) -> Option<image_paste::Reader> {
    match request() {
        Ok(Some(read)) => Some(read),
        Ok(None) => {
            toast::info(ctx, "The clipboard changed. Paste the image again.");
            None
        }
        Err(error) => Some(Box::new(move || Err(error))),
    }
}

impl Pictures {
    pub fn renew_blank(&mut self) {
        self.keep_pastes(None);
        self.blank = None;
    }

    pub fn paste_scope(
        &mut self,
        cwd: &std::path::Path,
        chat: Option<super::Uuid>,
        agent: ruca_sessions::chat::Provider,
        account: Option<&str>,
    ) -> Id {
        let draft = chat.unwrap_or_else(|| *self.blank.get_or_insert_with(super::Uuid::new_v4));
        Id::new((cwd, draft, std::mem::discriminant(&agent), account))
    }

    /// Keep valid parked drafts. A reused slot with another provider,
    /// workspace, or account cannot receive the old request.
    pub fn keep_pastes(&mut self, owner: Option<Id>) {
        let before = self.draft.len();
        self.draft.retain_mut(|pick| {
            let Some(paste) = &mut pick.paste else {
                return true;
            };
            paste.owner = paste.owner.or(owner);
            owner.is_some() && paste.owner == owner
        });
        if self.draft.len() != before
            && self
                .viewer
                .as_ref()
                .is_some_and(|v| matches!(v.gallery, Gallery::Draft))
        {
            self.viewer = None;
            self.media.closed();
        }
    }

    pub(super) fn poll_images(&mut self) {
        for picked in &mut self.draft {
            picked.data.poll();
        }
        if !self.draft.iter().any(|d| d.paste.is_some())
            || self
                .draft
                .iter()
                .any(|d| matches!(d.data, Load::Reading(_)))
        {
            return;
        }
        // Resolve a burst in insertion order, irrespective of which transfer
        // finished first. Other picks retain their existing send-time check.
        let mut remaining = data::BYTES;
        for pick in &self.draft {
            if pick.paste.is_none()
                && let Load::Ready(ready) = &pick.data
            {
                remaining = remaining.saturating_sub(ready.file.bytes.len() as u64);
            }
        }
        for pick in &mut self.draft {
            if pick.paste.take().is_some()
                && let Load::Ready(ready) = &pick.data
            {
                if let Some(left) = remaining.checked_sub(ready.file.bytes.len() as u64) {
                    remaining = left;
                } else {
                    pick.data = Load::Failed("Choose images totaling at most 8 MiB.".into());
                }
            }
        }
    }

    /// An accepted marker blocks submission for its frame, even when the
    /// request is rejected before any bytes are transferred.
    pub fn paste(&mut self, ui: &Ui, field: Id, owner: Id) -> bool {
        let ctx = ui.ctx();
        if !ui.memory(|m| m.has_focus(field)) {
            return false;
        }
        let Some(request) = pasted(ui, field, owner) else {
            return false;
        };
        let Some(request) = request else {
            // A marker for another input must not submit this draft.
            return true;
        };
        if !self.room() {
            toast::info(ctx, "A message can include at most four images.");
            return true;
        }
        let Some(read) = reader(ctx, request) else {
            return true;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let slot = Reservation {
            owner: Some(owner),
            cancelled: cancelled.clone(),
        };
        let draw = ctx.clone();
        let job = Job::start(ctx, move || {
            let check = || {
                if cancelled.load(Ordering::Acquire) {
                    Err(io::Error::other("Image paste cancelled."))
                } else {
                    Ok(())
                }
            };
            let load = || {
                check()?;
                let bytes = read()?;
                check()?;
                let file = File::clipboard(bytes)?;
                check()?;
                Ready::new(&draw, file)
            };
            load().map_err(|e| io::Error::other(format!("Image paste failed. {e}")))
        });
        self.draft.push(Draft {
            id: super::Uuid::new_v4(),
            kept: None,
            paste: Some(slot),
            data: Load::Reading(job),
            notes: Vec::new(),
        });
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests;
