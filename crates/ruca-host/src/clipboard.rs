//! Connection-bound image uploads. The caller cannot select a filesystem path,
//! execution host or extension. Only this runtime's temporary files are releasable.
use crate::shares::{DENIED, Fault, INVALID};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use ruca_transport::catalog::{CLIPBOARD_CHUNK, CLIPBOARD_MAX};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

const FULL: Fault = ("clipboard_limit", "The temporary image quota is in use");
const IO: Fault = (
    "clipboard_unavailable",
    "Could not save the temporary image",
);
const TTL: Duration = Duration::from_secs(15 * 60);
const IMAGE_SLOTS: usize = 2;
const MAX_RETAINED: usize = 128 * 1024 * 1024;
struct Saved {
    file: NamedTempFile,
    created: Instant,
    size: usize,
}
pub(super) struct Images {
    files: Mutex<Vec<Saved>>,
    slots: Arc<Semaphore>,
    folder: tempfile::TempDir,
}
impl Images {
    pub(super) fn open(profile: &Path) -> anyhow::Result<Self> {
        let root = ruca_sessions::owner_directory(&profile.join("clipboard-images"))?;
        Ok(Self {
            files: Mutex::default(),
            slots: Arc::new(Semaphore::new(IMAGE_SLOTS)),
            folder: tempfile::Builder::new()
                .prefix("temporary-")
                .tempdir_in(root)?,
        })
    }
    pub(super) fn upload_slots_in_use(&self) -> Option<usize> {
        IMAGE_SLOTS.checked_sub(self.slots.available_permits())
    }
    pub(super) fn retained_images(&self) -> Option<usize> {
        let files = self.files.try_lock().ok()?;
        Some(files.iter().filter(|f| f.created.elapsed() < TTL).count())
    }
    pub(super) fn expire(&self) {
        if let Ok(mut files) = self.files.lock() {
            files.retain(|f| f.created.elapsed() < TTL)
        }
    }
    fn save(&self, content: &str, expected: Option<&str>) -> Result<Value, Fault> {
        let bytes = STANDARD
            .decode(content)
            .or_else(|_| STANDARD_NO_PAD.decode(content))
            .map_err(|_| INVALID)?;
        if let Some(expected) = expected {
            let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
            let hex: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            if expected != hex {
                return Err((
                    "clipboard_hash_mismatch",
                    "Image content differs from the supplied digest",
                ));
            }
        }
        let suffix = ruca_sessions::chat::attachments::temporary_image_suffix(&bytes)
            .map_err(|_| INVALID)?;
        self.expire();
        let mut files = self.files.lock().map_err(|_| IO)?;
        if files.len() >= 64
            || files.iter().map(|f| f.size).sum::<usize>() + bytes.len() > MAX_RETAINED
        {
            return Err(FULL);
        }
        let mut file = tempfile::Builder::new()
            .prefix("image-")
            .suffix(suffix)
            .tempfile_in(self.folder.path())
            .map_err(|_| IO)?;
        file.write_all(&bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| IO)?;
        let path = file.path().to_str().ok_or(IO)?.to_owned();
        files.push(Saved {
            file,
            created: Instant::now(),
            size: bytes.len(),
        });
        Ok(json!(path))
    }
}

struct Pending {
    id: Uuid,
    expected: usize,
    content: String,
    touched: Instant,
    _permit: OwnedSemaphorePermit,
}
#[derive(Default)]
pub(super) struct Session(Option<Pending>);
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Start {
    expected_base64_length: usize,
    connection_id: Option<String>,
    file_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Single {
    content_base64: String,
    connection_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Append {
    upload_id: Uuid,
    offset: usize,
    content_base64: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Commit {
    upload_id: Uuid,
    expected_sha256: Option<String>,
}

impl Session {
    pub(super) fn expire(&mut self) {
        if self
            .0
            .as_ref()
            .is_some_and(|p| p.touched.elapsed() > Duration::from_secs(300))
        {
            self.0 = None
        }
    }
    pub(super) fn request(
        &mut self,
        images: &Images,
        method: &str,
        p: Value,
    ) -> Result<Value, Fault> {
        self.expire();
        if !p.is_object() {
            return Err(INVALID);
        }
        match method {
            "clipboard.saveImageAsTempFile" => {
                let q: Single = serde_json::from_value(p).map_err(|_| INVALID)?;
                if q.connection_id.is_some() {
                    return Err(DENIED);
                }
                if q.content_base64.is_empty() || q.content_base64.len() > CLIPBOARD_CHUNK {
                    return Err(INVALID);
                }
                let _permit = images.slots.try_acquire().map_err(|_| FULL)?;
                images.save(&q.content_base64, None)
            }
            "clipboard.startImageUpload" => {
                let q: Start = serde_json::from_value(p).map_err(|_| INVALID)?;
                if q.connection_id.is_some() {
                    return Err(DENIED);
                }
                if !(1..=CLIPBOARD_MAX).contains(&q.expected_base64_length)
                    || q.expected_base64_length % 4 == 1
                    || q.file_name.is_some_and(|s| {
                        s.is_empty()
                            || s.len() > 1024
                            || s.contains(['/', '\\'])
                            || s.chars().any(char::is_control)
                    })
                {
                    return Err(INVALID);
                }
                if self.0.is_some() {
                    return Err((
                        "upload_in_progress",
                        "Finish or abort the current image first",
                    ));
                }
                let id = Uuid::new_v4();
                self.0 = Some(Pending {
                    id,
                    expected: q.expected_base64_length,
                    content: String::new(),
                    touched: Instant::now(),
                    _permit: images.slots.clone().try_acquire_owned().map_err(|_| FULL)?,
                });
                Ok(json!({"uploadId":id}))
            }
            "clipboard.appendImageUploadChunk" => {
                let q: Append = serde_json::from_value(p).map_err(|_| INVALID)?;
                let upload = self
                    .0
                    .as_mut()
                    .filter(|u| u.id == q.upload_id)
                    .ok_or(DENIED)?;
                let chunk = q.content_base64;
                if chunk.is_empty()
                    || chunk.len() > CLIPBOARD_CHUNK
                    || !chunk
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
                {
                    return Err(INVALID);
                }
                let end = q
                    .offset
                    .checked_add(chunk.len())
                    .filter(|n| *n <= upload.expected)
                    .ok_or(INVALID)?;
                if upload.content.len() == q.offset {
                    upload.content.push_str(&chunk)
                } else if upload.content.get(q.offset..end) != Some(&chunk) {
                    return Err(INVALID);
                }
                upload.touched = Instant::now();
                Ok(json!({"receivedBase64Length":upload.content.len()}))
            }
            "clipboard.commitImageUpload" | "clipboard.abortImageUpload" => {
                let abort = method == "clipboard.abortImageUpload";
                if abort && p.as_object().is_none_or(|o| o.len() != 1) {
                    return Err(INVALID);
                }
                let q: Commit = serde_json::from_value(p).map_err(|_| INVALID)?;
                if self.0.as_ref().is_none_or(|u| u.id != q.upload_id) {
                    return Err(DENIED);
                }
                let upload = self.0.take().ok_or(DENIED)?;
                if abort {
                    return Ok(json!({"aborted":true}));
                }
                if upload.content.len() != upload.expected {
                    return Err(("clipboard_incomplete", "The image upload is incomplete"));
                }
                images.save(&upload.content, q.expected_sha256.as_deref())
            }
            "ruca.clipboard.release" => {
                let path = p["path"]
                    .as_str()
                    .filter(|_| p.as_object().is_some_and(|o| o.len() == 1))
                    .ok_or(INVALID)?;
                let mut files = images.files.lock().map_err(|_| IO)?;
                let i = files
                    .iter()
                    .position(|f| f.file.path().to_str() == Some(path))
                    .ok_or(DENIED)?;
                files.swap_remove(i).file.close().map_err(|_| IO)?;
                Ok(json!({"released":true}))
            }
            _ => Err(INVALID),
        }
    }
}
