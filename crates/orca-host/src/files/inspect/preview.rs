//! Scoped document entry and asset reads. All pins are rechecked before any bytes are returned.
use super::{Fault, INVALID, Scope, UNREADABLE, dir_id, parts, single_file};
use base64::{Engine, engine::general_purpose::STANDARD};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const UNAUTHORIZED: Fault = (
    "doc_preview_path_unauthorized",
    "Document preview path is outside its authority",
);
const CHANGED: Fault = (
    "doc_preview_file_changed",
    "The document changed while loading. Reload the preview",
);
const LARGE: Fault = ("file_too_large", "File exceeds the document preview limit");
const TEXT_PAGE_MAX: u64 = 10 * 1024 * 1024;
const BINARY_PAGE_MAX: u64 = 50 * 1024 * 1024;
const MAX_SAFE: u64 = (1 << 53) - 1;

pub(crate) fn is_preview(method: &str) -> bool {
    matches!(
        method,
        "files.readDocPreview" | "files.readDocPreviewChunk" | "files.readChatImage"
    )
}

#[derive(Eq, PartialEq)]
struct Version {
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

fn version(file: &File) -> Result<Version, Fault> {
    let metadata = file.metadata().map_err(|_| UNREADABLE)?;
    #[cfg(unix)]
    let (mtime_ns, ctime_ns) = {
        use std::os::unix::fs::MetadataExt;
        let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
        (
            ns(metadata.mtime(), metadata.mtime_nsec()),
            ns(metadata.ctime(), metadata.ctime_nsec()),
        )
    };
    #[cfg(windows)]
    let (mtime_ns, ctime_ns) = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
        };
        let mut basic = FILE_BASIC_INFO::default();
        // Query change time on the opened object. Windows creation time is a different timestamp.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(UNREADABLE);
        }
        let ns = |ticks: i64| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
        (ns(basic.LastWriteTime), ns(basic.ChangeTime))
    };
    Ok(Version {
        size: metadata.len(),
        mtime_ns,
        ctime_ns,
    })
}

struct Pin<'a> {
    names: Vec<&'a str>,
    handle: Handle,
    version: Option<Version>,
}

impl<'a> Pin<'a> {
    fn open(scope: &Scope<'_>, text: &'a str, allow_root: bool) -> Result<Self, Fault> {
        let names = if allow_root && matches!(text, "" | ".") {
            Vec::new()
        } else {
            parts(text)?
        };
        let (handle, version) = Self::resolve(scope, &names)?;
        if !allow_root && version.is_none() {
            return Err(UNAUTHORIZED);
        }
        Ok(Self {
            names,
            handle,
            version,
        })
    }
    fn resolve(scope: &Scope<'_>, names: &[&str]) -> Result<(Handle, Option<Version>), Fault> {
        let Some((name, parents)) = names.split_last() else {
            return Ok((dir_id(&scope.share.root)?, None));
        };
        let parent = scope.directory(parents)?.ok_or(UNREADABLE)?;
        if parent
            .symlink_metadata(name)
            .map_err(|_| UNREADABLE)?
            .is_dir()
        {
            let child = scope.child(&parent, name)?.ok_or(UNREADABLE)?;
            return Ok((dir_id(&child)?, None));
        }
        let file = single_file(&parent, name)?.into_std();
        let stamp = version(&file)?;
        Ok((
            Handle::from_file(file).map_err(|_| UNREADABLE)?,
            Some(stamp),
        ))
    }
    fn covers(&self, scope: &Scope<'_>, target: &Self) -> Result<bool, Fault> {
        if self.handle == target.handle {
            return Ok(true);
        }
        if self.version.is_some() || self.names.len() >= target.names.len() {
            return Ok(false);
        }
        let prefix = scope
            .directory(&target.names[..self.names.len()])?
            .ok_or(UNREADABLE)?;
        Ok(dir_id(&prefix)? == self.handle)
    }
    fn validate(&self, scope: &Scope<'_>) -> Result<(), Fault> {
        let (handle, version) = Self::resolve(scope, &self.names).map_err(|_| CHANGED)?;
        if self.handle != handle || self.version != version {
            return Err(CHANGED);
        }
        Ok(())
    }
}

struct Document<'a> {
    entry: Pin<'a>,
    target: Pin<'a>,
    roots: Vec<Pin<'a>>,
}
impl<'a> Document<'a> {
    fn open(scope: &Scope<'_>, p: &'a Value) -> Result<Self, Fault> {
        let entry = Pin::open(
            scope,
            p["entryRelativePath"].as_str().ok_or(INVALID)?,
            false,
        )?;
        let target = Pin::open(scope, p["relativePath"].as_str().ok_or(INVALID)?, false)?;
        let mut authorized = entry.handle == target.handle;
        let mut roots = Vec::new();
        match p.get("implicitRootRelativePath") {
            Some(Value::Null) => (),
            Some(Value::String(s)) => {
                let pin = Pin::open(scope, s, true)?;
                if !pin.names.is_empty() {
                    authorized |= pin.covers(scope, &target)?;
                }
                roots.push(pin);
            }
            _ => return Err(INVALID),
        }
        let explicit = p["authorizedRootRelativePaths"]
            .as_array()
            .filter(|v| v.len() <= 64)
            .ok_or(INVALID)?;
        for p in explicit {
            let pin = Pin::open(scope, p.as_str().ok_or(INVALID)?, true)?;
            authorized |= pin.covers(scope, &target)?;
            roots.push(pin);
        }
        if !authorized {
            return Err(UNAUTHORIZED);
        }
        Ok(Self {
            entry,
            target,
            roots,
        })
    }
    fn validate(&self, scope: &Scope<'_>) -> Result<(), Fault> {
        self.entry.validate(scope)?;
        self.target.validate(scope)?;
        for root in &self.roots {
            root.validate(scope)?;
        }
        Ok(())
    }
}

fn mime(name: &str, media: bool) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "mp3" if media => "audio/mpeg",
        "wav" if media => "audio/wav",
        "m4a" if media => "audio/mp4",
        "aac" if media => "audio/aac",
        "ogg" | "oga" | "opus" if media => "audio/ogg",
        "flac" if media => "audio/flac",
        "mp4" | "m4v" if media => "video/mp4",
        "mov" if media => "video/quicktime",
        "webm" if media => "video/webm",
        _ => return None,
    })
}
fn range(file: &File, offset: u64, len: u64) -> Result<Vec<u8>, Fault> {
    let mut file = file;
    file.seek(SeekFrom::Start(offset)).map_err(|_| UNREADABLE)?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 != len {
        return Err(CHANGED);
    }
    Ok(bytes)
}
fn binary_limit(request_id: &str) -> Result<u64, Fault> {
    // Reserve the RPC envelope and the JSON-escaped ID before sizing the base64 content.
    let overhead =
        br#"{"content":"","isBinary":true,"isImage":true,"mimeType":"application/octet-stream"}"#
            .len();
    let id_len = serde_json::to_vec(request_id).map_err(|_| INVALID)?.len();
    Ok(((4 * 1024 * 1024usize).saturating_sub(4096 + overhead + id_len) / 4 * 3) as u64)
}

fn chat_image(scope: &Scope<'_>, p: &Value, request_id: &str) -> Result<Value, Fault> {
    const NOT_IMAGE: Fault = (
        "not_an_image",
        "The selected file is not a supported chat image",
    );
    if p.as_object().is_none_or(|o| o.len() != 2) {
        return Err(INVALID);
    }
    let text = p["path"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or(INVALID)?;
    let path = Path::new(text);
    let relative = if path.is_absolute() {
        path.strip_prefix(&scope.share.path)
            .or_else(|_| path.strip_prefix(&scope.share.supplied_path))
            .ok()
            .and_then(Path::to_str)
            .ok_or(super::DENIED)?
    } else {
        text
    };
    let pin = Pin::open(scope, relative, false)?;
    let name = pin.names.last().ok_or(INVALID)?;
    let extension = Path::new(name).extension();
    let named = match extension {
        Some(e) if e.eq_ignore_ascii_case("avif") => Some("image/avif"),
        Some(_) => Some(
            mime(name, false)
                .filter(|m| m.starts_with("image/"))
                .ok_or(NOT_IMAGE)?,
        ),
        None => None,
    };
    let size = pin.version.as_ref().ok_or(UNREADABLE)?.size;
    if size > binary_limit(request_id)? {
        return Err(LARGE);
    }
    let bytes = range(pin.handle.as_file(), 0, size)?;
    let kind = named
        .or_else(|| orca_workspace::file_metadata::inline_image_mime(&bytes))
        .ok_or(NOT_IMAGE)?;
    pin.validate(scope)?;
    Ok(json!({"content":STANDARD.encode(bytes),"isBinary":true,"isImage":true,"mimeType":kind}))
}

fn whole(doc: &Pin<'_>, size: u64, name: &str, request_id: &str) -> Result<Value, Fault> {
    let kind = mime(name, false);
    let limit = if kind.is_some() {
        binary_limit(request_id)?
    } else {
        super::MAX_BYTES as u64
    };
    if size > limit {
        return Err(LARGE);
    }
    let bytes = range(doc.handle.as_file(), 0, size)?;
    Ok(if let Some(mime) = kind {
        json!({"content":STANDARD.encode(bytes),"isBinary":true,"mimeType":mime})
    } else if bytes.iter().take(8192).any(|&b| b == 0) {
        json!({"content":"","isBinary":true})
    } else {
        json!({"content":String::from_utf8_lossy(&bytes),"isBinary":false})
    })
}

fn millis(ns: i128) -> f64 {
    ns.div_euclid(1_000_000_000) as f64 * 1000.0 + ns.rem_euclid(1_000_000_000) as f64 / 1_000_000.0
}

fn chunk(doc: &Pin<'_>, v: &Version, name: &str, p: &Value) -> Result<Value, Fault> {
    let length = p["length"]
        .as_u64()
        .filter(|n| (1..=super::MAX_BYTES as u64).contains(n))
        .ok_or(INVALID)?;
    let offset = p["offset"]
        .as_u64()
        .filter(|n| *n <= MAX_SAFE - (length - 1))
        .ok_or(INVALID)?;
    let media = p
        .get("media")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let kind = mime(name, media);
    let streaming = kind.is_some_and(|m| m.starts_with("audio/") || m.starts_with("video/"));
    if v.size > MAX_SAFE
        || !streaming
            && v.size
                > if kind.is_some() {
                    BINARY_PAGE_MAX
                } else {
                    TEXT_PAGE_MAX
                }
    {
        return Err(LARGE);
    }
    let bytes = range(
        doc.handle.as_file(),
        offset.min(v.size),
        length.min(v.size.saturating_sub(offset)),
    )?;
    let mut out = json!({"contentBase64":STANDARD.encode(&bytes),"bytesRead":bytes.len(),"eof":offset+bytes.len() as u64>=v.size,"size":v.size,
        "mtimeMs":millis(v.mtime_ns),"ctimeMs":millis(v.ctime_ns)});
    if let Some(m) = kind {
        out["mimeType"] = json!(m);
    }
    Ok(out)
}

pub(super) fn read(
    scope: &Scope<'_>,
    method: &str,
    p: &Value,
    request_id: &str,
) -> Result<Value, Fault> {
    if method == "files.readChatImage" {
        return chat_image(scope, p, request_id);
    }
    let paged = method == "files.readDocPreviewChunk";
    if !p.as_object().is_some_and(|o| {
        o.keys().all(|key| {
            matches!(
                key.as_str(),
                "worktree"
                    | "relativePath"
                    | "entryRelativePath"
                    | "implicitRootRelativePath"
                    | "authorizedRootRelativePaths"
            ) || paged && matches!(key.as_str(), "offset" | "length" | "media")
        })
    }) {
        return Err(INVALID);
    }
    let doc = Document::open(scope, p)?;
    let v = doc.target.version.as_ref().ok_or(UNAUTHORIZED)?;
    let name = doc.target.names.last().ok_or(INVALID)?;
    let reply = if paged {
        chunk(&doc.target, v, name, p)?
    } else {
        whole(&doc.target, v.size, name, request_id)?
    };
    doc.validate(scope)?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shares::Shares;
    use orca_workspace::{ProjectKind, Store};
    use std::fs;

    #[test]
    fn doc_preview_rechecks_open_entry_target_and_authority() -> anyhow::Result<()> {
        let area = tempfile::tempdir()?;
        let work = area.path().join("work");
        fs::create_dir_all(work.join("assets"))?;
        fs::create_dir_all(work.join("extra"))?;
        fs::write(work.join("entry"), "abc")?;
        fs::write(work.join("assets/file"), "def")?;
        let store = Store::new(area.path().join("profile"));
        store.add_as(&work, ProjectKind::Folder)?;
        let shares = Shares::open(&store, std::slice::from_ref(&work))?;
        let scope = Scope {
            share: &shares.0[0],
            nested: vec![],
            protected: &[],
        };
        let p = json!({"relativePath":"assets/file","entryRelativePath":"entry","implicitRootRelativePath":"assets","authorizedRootRelativePaths":["extra"]});
        for name in ["entry", "assets/file"] {
            let doc = Document::open(&scope, &p).unwrap();
            let f = fs::OpenOptions::new().write(true).open(work.join(name))?;
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_650_000_000))?;
            assert_eq!(doc.validate(&scope), Err(CHANGED), "{name}");
        }
        #[cfg(unix)]
        for name in ["entry", "extra"] {
            let doc = Document::open(&scope, &p).unwrap();
            fs::rename(work.join(name), work.join(format!("{name}.old")))?;
            if name == "entry" {
                fs::copy(work.join("entry.old"), work.join(name))?;
            } else {
                fs::create_dir(work.join(name))?;
            }
            assert_eq!(doc.validate(&scope), Err(CHANGED), "{name}");
        }
        Ok(())
    }
}
