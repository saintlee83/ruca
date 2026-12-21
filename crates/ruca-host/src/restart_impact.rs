//! Transient work in this host process. The supervisor, desktop and detached
//! workers have independent lifetimes. No process inspection or state refresh.
use crate::{
    Host, UPLOAD_SLOTS,
    shares::{DENIED, Fault, INVALID},
};
pub(super) use ruca_remote::restart_impact::METHOD;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
mod tests;

pub(super) struct Activity {
    enabled: bool,
    connections: AtomicUsize,
    requests: AtomicUsize,
}

#[must_use]
pub(super) struct Lease<'a>(&'a AtomicUsize);

impl<'a> Lease<'a> {
    fn new(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Activity {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            connections: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn connected(&self) -> Option<Lease<'_>> {
        self.enabled.then(|| Lease::new(&self.connections))
    }

    pub(super) fn request(&self, method: &str) -> Option<Lease<'_>> {
        (self.enabled && method != METHOD).then(|| Lease::new(&self.requests))
    }

    fn read(
        &self,
        mobile: bool,
        params: &Value,
        capture: impl FnOnce() -> Resources,
    ) -> Result<Value, Fault> {
        if mobile || !self.enabled {
            return Err(DENIED);
        }
        if params.as_object().is_none_or(|p| !p.is_empty()) {
            return Err(INVALID);
        }
        let work = capture();
        let others = self.connections.load(Ordering::Relaxed).checked_sub(1);
        let pending = self.requests.load(Ordering::Relaxed);
        Ok(work.report(others, pending))
    }
}

// Keep all host data behind a count-only boundary. None is unknown, including
// when a lock is held. Sampling must never wait on, expire or mutate a transfer.
#[cfg_attr(test, derive(Default))]
struct Resources {
    coordinators: usize,
    unsaved: Option<usize>,
    upload_slots: Option<usize>,
    chunked: Option<(usize, usize)>,
    folder_receipts: Option<usize>,
    skill_bundles: usize,
    image_slots: Option<usize>,
    images: Option<usize>,
    releases: Option<usize>,
}

pub(super) fn query(host: &Host, mobile: bool, params: &Value) -> Result<Value, Fault> {
    host.restart_impact.read(mobile, params, || Resources {
        coordinators: host.runs.as_ref().map_or(0, |r| r.active_coordinators()),
        unsaved: host.cleanup.reported_unsaved_workspaces(),
        upload_slots: UPLOAD_SLOTS.checked_sub(host.upload_slots.available_permits()),
        chunked: host.resumable_uploads.transfer_counts(),
        folder_receipts: host.resumable_uploads.folder_receipts(),
        skill_bundles: host.skills.staged_bundles(),
        image_slots: host
            .clipboard
            .as_ref()
            .map_or(Some(0), |c| c.upload_slots_in_use()),
        images: host
            .clipboard
            .as_ref()
            .map_or(Some(0), |c| c.retained_images()),
        releases: host
            .managed
            .as_ref()
            .map_or(Some(0), |m| m.staged_releases()),
    })
}

impl Resources {
    fn report(&self, others: Option<usize>, pending: usize) -> Value {
        let mut before = vec![
            "Save local edits and check every connected editor. Only reported workspaces are counted.",
            "Confirm worker lifetimes with the service supervisor before restarting.",
        ];
        let mut after = vec![
            "Reconnect with the current host link and renew subscriptions and unsaved editor reports.",
        ];
        if others != Some(0) || pending != 0 {
            before.push("Notify connected clients and wait for request replies.");
            after.push("Check the outcome of unanswered writes before retrying them.");
        }
        if self.coordinators != 0 {
            before.push(
                "Keep the approved run plans and wait for coordinators to finish if possible.",
            );
            after.push("Restore the same run approvals. Check run coordinator-status and resume the existing run with run coordinate.");
        }
        if self.upload_slots != Some(0)
            || self.chunked != Some((0, 0))
            || self.folder_receipts != Some(0)
        {
            before.push("Keep upload sources and confirm file saves, attachments and folder imports. Transfer receipts expire on restart.");
            after.push("Verify the destination or attachment and its SHA-256 before transferring missing data from the start. Inspect partial folders before choosing a new destination.");
        }
        if self.skill_bundles != 0 {
            before.push("Keep the original skill bundle until installation is confirmed.");
            after.push("Check the installed skill hash before uploading the bundle again.");
        }
        if self.image_slots != Some(0) || self.images != Some(0) {
            before.push(
                "Save original clipboard images. Temporary image references may stop working.",
            );
            after.push("Upload any required clipboard image again and use the new reference.");
        }
        if self.releases != Some(0) {
            before.push("Wait for backend operations to finish. A staged release is temporary.");
            after.push("Check managed-runtime status and the new approval before staging the signed release again.");
        }
        json!({
            "scope": "thisHostProcess",
            "advisory": "Counts are sampled independently. Null means unknown. Zero does not guarantee a safe restart.",
            "counts": {
                "otherAuthenticatedConnections": others,
                "inFlightRpcRequests": pending,
                "activeRunCoordinators": self.coordinators,
                "reportedUnsavedWorkspaces": self.unsaved,
                "fileOrAttachmentSlotsInUse": self.upload_slots,
                "unconfirmedChunkUploads": self.chunked.map(|p|p.0),
                "publishedChunkReceipts": self.chunked.map(|p|p.1),
                "folderImportReceipts": self.folder_receipts,
                "stagedSkillBundles": self.skill_bundles,
                "clipboardUploadSlotsInUse": self.image_slots,
                "temporaryClipboardImages": self.images,
                "stagedBackendReleases": self.releases,
            },
            "coverage": [
                "Connections include other authenticated runtime and mobile sockets. RPC counts cover active handlers. They exclude this diagnostic, deferred replies, background work and ongoing streams.",
                "Upload slots include setup and finalization. File and folder receipts can remain after publication. Unconfirmed transfers may already have written data.",
                "Each workspace reported as unsaved by connected editors counts once. This count is unknown when editor reporting is disabled.",
                "Coordinators count active run drivers in this host. Staged backend releases count temporary copies held by this host.",
                "The impact on detached terminals, agents and external services is unknown."
            ],
            "beforeRestart": before,
            "afterRestart": after,
        })
    }
}
