//! Terminal links bind a live PTY, one owner-selected physical file and the requesting connection.
use super::{Scope, nested, parts, preview, single_file};
use crate::{
    Host,
    files::{
        browse, edit,
        stat::{self, Version},
        valid_edit_name, validate_edits,
    },
    shares::{DENIED, Fault, INVALID, Share, Shares},
    terminals::active,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::digest::{self, SHA256};
use ruca_sessions::{Session, State, Store as Sessions};
use ruca_workspace::{Store, canonical_path};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(crate) const METHODS: [&str; 5] = [
    "files.resolveTerminalPath",
    "files.readTerminalArtifact",
    "files.readTerminalArtifactPreview",
    "files.readTerminalArtifactChunk",
    "files.statTerminalArtifact",
];
const TTL: Duration = Duration::from_secs(600);
const MAX_FILE: u64 = 10 * 1024 * 1024;
const STALE: Fault = (
    "terminal_file_grant_stale",
    "The approved terminal file changed",
);
const LARGE: Fault = (
    "file_too_large",
    "The terminal file exceeds the requested read limit",
);
const BINARY: Fault = ("binary_file", "The terminal artifact is binary");
pub(crate) fn handles(method: &str) -> bool {
    METHODS.contains(&method) || method == "files.writeTerminalArtifact"
}

struct Approved {
    editable: bool,
    worktree: String,
    terminal: Uuid,
    born: u64,
    path: PathBuf,
    relative: Option<String>,
    parent: browse::Grant,
    leaf: String,
    handle: Handle,
    protected: Vec<Handle>,
}
pub(crate) struct Grants {
    items: Vec<Approved>,
    reads: tokio::sync::Semaphore,
}
impl Grants {
    pub fn enabled(&self) -> bool {
        !self.items.is_empty()
    }
    pub fn writable(&self) -> bool {
        self.items.iter().any(|entry| entry.editable)
    }
    pub fn open(
        store: &Store,
        terminals: &Shares,
        active: &active::Grants,
        args: &[PathBuf],
        edits: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            args.len().is_multiple_of(3)
                && edits.len().is_multiple_of(3)
                && args.len() + edits.len() <= 48,
            "Choose at most sixteen terminal file approvals"
        );
        let mut files = Vec::new();
        for (spec, editable) in args
            .chunks_exact(3)
            .map(|v| (v, false))
            .chain(edits.chunks_exact(3).map(|v| (v, true)))
        {
            let workspace = std::path::absolute(&spec[0])?;
            let share = terminals
                .0
                .iter()
                .find(|s| s.path == workspace || s.supplied_path == workspace)
                .ok_or_else(|| anyhow::anyhow!("Share this terminal worktree first"))?;
            let terminal = Uuid::parse_str(spec[1].to_str().unwrap_or_default())?;
            let live = live_session(store, terminals, active, share, terminal).map_err(|_| {
                anyhow::anyhow!("Choose a live PTY in the shared registered worktree")
            })?;
            let born = live.info()?.created_ms;
            let input = share.path.join(&spec[2]);
            anyhow::ensure!(
                input.to_str().is_some_and(|p| p.len() <= 4096)
                    && !input
                        .components()
                        .any(|c| c == std::path::Component::ParentDir),
                "Choose a local file without traversal"
            );
            crate::shares::guard_wsl(&input)
                .map_err(|(code, reason)| anyhow::anyhow!("{code}: {reason}"))?;
            let leaf = input
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| valid_edit_name(n))
                .ok_or_else(|| anyhow::anyhow!("Choose a regular file"))?
                .to_owned();
            let parent_path = input
                .parent()
                .ok_or_else(|| anyhow::anyhow!("Choose a file with a parent directory"))?;
            let parent = browse::Grant::open(parent_path)?;
            let file = parent
                .checked_root()
                .and_then(|d| single_file(&d, &leaf))
                .map_err(|_| anyhow::anyhow!("Choose a single-link regular file"))?;
            let handle = Handle::from_file(file.into_std())?;
            let path = canonical_path(&input)?;
            let relative = path
                .strip_prefix(&share.path)
                .ok()
                .and_then(Path::to_str)
                .map(str::to_owned);
            let protected = validate_edits(std::slice::from_ref(share), store, credentials)?;
            if editable {
                let root = canonical_path(parent_path)?;
                let edit_root = Share::open(root.clone(), root, store.get(&share.project)?)?;
                validate_edits(&[edit_root], store, credentials)?;
                anyhow::ensure!(
                    !is_binary_name(&leaf)
                        && !crate::files::binary_extension(&leaf)
                        && handle.as_file().metadata()?.len()
                            <= crate::files::MAX_EDIT_BYTES as u64,
                    "Choose a UTF-8 text file up to 128 KiB"
                );
            }
            let entry = Approved {
                editable,
                worktree: share.id.clone(),
                terminal,
                born,
                path,
                relative,
                parent,
                leaf,
                handle,
                protected,
            };
            entry
                .file(store, share)
                .map_err(|_| anyhow::anyhow!("The selected file is protected or changed"))?;
            anyhow::ensure!(
                !files
                    .iter()
                    .any(|f: &Approved| f.terminal == terminal && f.path == entry.path),
                "Duplicate terminal file approval"
            );
            files.push(entry);
        }
        Ok(Self {
            items: files,
            reads: tokio::sync::Semaphore::new(4),
        })
    }
}

fn live_session(
    store: &Store,
    terminals: &Shares,
    active: &active::Grants,
    share: &Share,
    id: Uuid,
) -> Result<Session, Fault> {
    let sess = Sessions::at(store.profile_dir())
        .and_then(|s| s.open(id))
        .map_err(|_| DENIED)?;
    let info = sess.info().map_err(|_| DENIED)?;
    if info.cwd != share.session_cwd || info.state != State::Running {
        return Err(DENIED);
    }
    if active.identity(store, [terminals, terminals], &json!({"terminal":id}))?["identity"]["live"]
        != true
    {
        return Err(DENIED);
    }
    Ok(sess)
}

impl Approved {
    fn live<'a>(&self, host: &'a Host, selector: &str) -> Result<(&'a Share, Session), Fault> {
        let share = host
            .terminals
            .0
            .iter()
            .find(|s| s.id == self.worktree && s.matches(selector))
            .ok_or(DENIED)?;
        let session = live_session(
            &host.store,
            &host.terminals,
            &host.active_terminals,
            share,
            self.terminal,
        )?;
        if session.info().map_err(|_| DENIED)?.created_ms != self.born {
            return Err(DENIED);
        }
        Ok((share, session))
    }
    fn file(&self, store: &Store, share: &Share) -> Result<File, Fault> {
        let dir = if let Some(relative) = &self.relative {
            let path = parts(relative)?;
            let (_, parents) = path.split_last().ok_or(DENIED)?;
            let scope = Scope {
                share,
                nested: nested(share, store)?,
                protected: &self.protected,
            };
            scope.directory(parents)?.ok_or(DENIED)?
        } else {
            let dir = self.parent.checked_root()?;
            let parent = self.path.parent().ok_or(DENIED)?;
            for forbidden in &self.protected {
                if edit::within(parent, forbidden).map_err(|_| DENIED)? {
                    return Err(DENIED);
                }
            }
            dir
        };
        if super::dir_id(&dir)? != super::dir_id(&self.parent.checked_root()?)? {
            return Err(STALE);
        }
        let file = single_file(&dir, &self.leaf)?.into_std();
        let current = Handle::from_file(file.try_clone().map_err(|_| STALE)?).map_err(|_| STALE)?;
        if self.handle != current {
            return Err(STALE);
        }
        Ok(file)
    }
    fn read(&self, host: &Host, selector: &str) -> Result<(Vec<u8>, Version), Fault> {
        let (share, _) = self.live(host, selector)?;
        let file = self.file(&host.store, share)?;
        let before = stat::version(&file)?;
        if before.size > MAX_FILE {
            return Err(LARGE);
        }
        let mut data = Vec::with_capacity(before.size as usize);
        file.take(before.size + 1)
            .read_to_end(&mut data)
            .map_err(|_| STALE)?;
        let (share, _) = self.live(host, selector)?;
        if data.len() as u64 != before.size
            || stat::version(&self.file(&host.store, share)?)? != before
        {
            return Err(STALE);
        }
        Ok((data, before))
    }
}

fn printed(session: &Session, text: &str) -> Result<bool, Fault> {
    let (_, _, end) = session.output_page(0, 0).map_err(|_| DENIED)?;
    let (_, log, _) = session
        .output_page(end.saturating_sub(128 * 1024), 128 * 1024)
        .map_err(|_| DENIED)?;
    let log = String::from_utf8_lossy(&log);
    let boundary = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\'' | '"' | '(' | ')' | '[' | ']' | '<' | '>')
    };
    Ok(log.match_indices(text).any(|(at, s)| {
        log[..at].chars().next_back().is_none_or(boundary)
            && log[at + s.len()..]
                .chars()
                .next()
                .is_none_or(|c| boundary(c) || c == ':')
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resolve {
    worktree: String,
    terminal: Uuid,
    path_text: String,
    cwd: Option<PathBuf>,
    #[serde(default)]
    cross_workspace: bool,
}
struct Lease {
    item: usize,
    version: Version,
    digest: digest::Digest,
    until: Instant,
}
#[derive(Default)]
pub(crate) struct Connection {
    leases: HashMap<Uuid, Lease>,
}
impl Connection {
    fn expire(&mut self, now: Instant) {
        self.leases.retain(|_, grant| grant.until > now);
    }
    pub fn request(
        &mut self,
        host: &Host,
        method: &str,
        p: &Value,
        request: &str,
    ) -> Result<Value, Fault> {
        let _slot = host.terminal_files.reads.try_acquire().map_err(|_| {
            (
                "terminal_file_grant_limit",
                "Too many active terminal file reads",
            )
        })?;
        self.expire(Instant::now());
        if method == "files.resolveTerminalPath" {
            let args: Resolve = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
            if args.path_text.is_empty() || args.path_text.len() > 4096 || args.cross_workspace {
                return Err(INVALID);
            }
            let share = host
                .terminals
                .0
                .iter()
                .find(|s| s.matches(&args.worktree))
                .ok_or(DENIED)?;
            if args
                .cwd
                .as_ref()
                .is_some_and(|cwd| cwd != &share.path && cwd != &share.supplied_path)
            {
                return Err(DENIED);
            }
            let printed_path = if args.path_text.starts_with("file:") {
                let url = url::Url::parse(&args.path_text).map_err(|_| INVALID)?;
                if url.host_str().is_some_and(|h| h != "localhost")
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(DENIED);
                }
                url.to_file_path().map_err(|_| INVALID)?
            } else {
                PathBuf::from(&args.path_text)
            };
            if printed_path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
            {
                return Err(DENIED);
            }
            let requested = share.path.join(printed_path);
            let (item, approval) = host
                .terminal_files
                .items
                .iter()
                .enumerate()
                .find(|(_, a)| {
                    a.terminal == args.terminal && a.worktree == share.id && a.path == requested
                })
                .ok_or(DENIED)?;
            let (_, session) = approval.live(host, &args.worktree)?;
            if !printed(&session, &args.path_text)? {
                return Err(DENIED);
            }
            let (data, version) = approval.read(host, &args.worktree)?;
            let target = if let Some(relative) = &approval.relative
                && !approval.editable
            {
                json!({"kind":"worktree-file","provider":"local","relativePath":relative,"absolutePath":approval.path})
            } else {
                if self.leases.len() >= 32 {
                    return Err((
                        "terminal_file_grant_limit",
                        "Too many live terminal file grants",
                    ));
                }
                let id = Uuid::new_v4();
                let binary =
                    is_binary_name(&approval.leaf) || data.iter().take(8192).any(|b| *b == 0);
                let mut t = json!({"kind":"absolute-file","provider":"local","absolutePath":approval.path,"grantId":id,"byteLength":version.size,"readOnly":true});
                if binary {
                    t["binary"] = true.into()
                }
                if approval.editable
                    && !binary
                    && data.len() <= crate::files::MAX_EDIT_BYTES
                    && !data.contains(&0)
                    && std::str::from_utf8(&data).is_ok()
                {
                    t["readOnly"] = false.into();
                    t["sha256"] = hex_digest(&data).into();
                }
                self.leases.insert(
                    id,
                    Lease {
                        item,
                        version,
                        digest: digest::digest(&SHA256, &data),
                        until: Instant::now() + TTL,
                    },
                );
                t
            };
            return Ok(
                json!({"worktree":share.id,"relativePath":approval.relative,"absolutePath":approval.path,"exists":true,"isDirectory":false,"openTarget":target}),
            );
        }
        let fields = p.as_object().ok_or(INVALID)?;
        let paged = method == "files.readTerminalArtifactChunk";
        let writing = method == "files.writeTerminalArtifact";
        if !fields.keys().all(|k| {
            matches!(k.as_str(), "worktree" | "grantId" | "absolutePath")
                || paged && matches!(k.as_str(), "offset" | "length")
                || writing && matches!(k.as_str(), "content" | "expectedSha256")
        }) {
            return Err(INVALID);
        }
        let id = Uuid::parse_str(p["grantId"].as_str().ok_or(INVALID)?).map_err(|_| DENIED)?;
        let lease = self.leases.get_mut(&id).ok_or(DENIED)?;
        let approval = &host.terminal_files.items[lease.item];
        if (writing && !approval.editable) || p["absolutePath"].as_str() != approval.path.to_str() {
            return Err(DENIED);
        }
        let (bytes, version) = approval.read(host, p["worktree"].as_str().ok_or(INVALID)?)?;
        if version != lease.version
            || digest::digest(&SHA256, &bytes).as_ref() != lease.digest.as_ref()
        {
            return Err(STALE);
        }
        if lease.until <= Instant::now() {
            return Err(DENIED);
        }
        if writing {
            let result = approval.replace(host, p, &bytes, lease)?;
            self.leases.remove(&id);
            return Ok(result);
        }
        let result = artifact(method, p, &bytes, &version, approval, request)?;
        lease.until = Instant::now() + TTL;
        Ok(result)
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    digest::digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Approved {
    // Atomic publication changes the physical file identity, which retires
    // this owner's grant. A different inode never inherits write access.
    fn replace(&self, host: &Host, p: &Value, bytes: &[u8], lease: &Lease) -> Result<Value, Fault> {
        let expected = p["expectedSha256"].as_str().ok_or(INVALID)?;
        let content = p["content"].as_str().ok_or(INVALID)?;
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        if !self.editable
            || bytes.len() > crate::files::MAX_EDIT_BYTES
            || bytes.contains(&0)
            || std::str::from_utf8(bytes).is_err()
        {
            return Err(DENIED);
        }
        if expected != hex_digest(bytes) {
            return Err(STALE);
        }
        host.active_terminals.with_session(
            &host.store,
            [&host.terminals, &host.terminals],
            &self.terminal.to_string(),
            |session, share| {
                if !share.matches(selector) || share.id != self.worktree {
                    return Err(DENIED);
                }
                let dir = self.parent.checked_root()?;
                let recheck = || {
                    let info = session.info().map_err(|_| DENIED)?;
                    if info.state != State::Running
                        || info.created_ms != self.born
                        || lease.until <= Instant::now()
                    {
                        return Err(DENIED);
                    }
                    if stat::version(&self.file(&host.store, share)?)? != lease.version {
                        return Err(STALE);
                    }
                    Ok(())
                };
                recheck()?;
                let current = single_file(&dir, &self.leaf)?;
                let reads = crate::files::Reads::default();
                reads.record(&share.id, &self.leaf, &dir, &self.leaf, &current, bytes)?;
                let before = reads.take(&share.id, &self.leaf).ok_or(STALE)?;
                let mut reply = edit::replace(
                    &dir,
                    &self.leaf,
                    &json!({"content":content}),
                    Some(&before),
                    recheck,
                    || Err(DENIED),
                )?;
                if reply["ok"] == true {
                    reply["sha256"] = hex_digest(content.as_bytes()).into();
                    reply["bytesWritten"] = content.len().into();
                }
                Ok(reply)
            },
        )
    }
}

fn is_binary_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "avif"
                    | "bmp"
                    | "gif"
                    | "heic"
                    | "ico"
                    | "jpeg"
                    | "jpg"
                    | "mov"
                    | "mp3"
                    | "mp4"
                    | "pdf"
                    | "png"
                    | "webp"
                    | "zip"
            )
        })
}

fn artifact(
    method: &str,
    p: &Value,
    bytes: &[u8],
    v: &Version,
    file: &Approved,
    id: &str,
) -> Result<Value, Fault> {
    if method == "files.statTerminalArtifact" {
        return Ok(
            json!({"size":v.size,"isDirectory":false,"mtime":stat::millis(v.mtime_ns),"ctime":stat::millis(v.ctime_ns)}),
        );
    }
    if method == "files.readTerminalArtifactChunk" {
        let len = p["length"]
            .as_u64()
            .filter(|n| (1..=512 * 1024).contains(n))
            .ok_or(INVALID)?;
        let at = p["offset"]
            .as_u64()
            .filter(|n| *n <= (1u64 << 53) - len)
            .ok_or(INVALID)?;
        let from = at.min(v.size) as usize;
        let to = (at + len).min(v.size) as usize;
        return Ok(
            json!({"contentBase64":STANDARD.encode(&bytes[from..to]),"bytesRead":to-from,"eof":to==bytes.len()}),
        );
    }
    let preview = method == "files.readTerminalArtifactPreview";
    if preview
        && let Some(kind) = preview::explorer_mime(&file.leaf)
            .or_else(|| preview::mime(&file.leaf, false).filter(|m| m.starts_with("font/")))
    {
        if v.size > preview::binary_limit(id)? {
            return Err(LARGE);
        }
        return Ok(
            json!({"content":STANDARD.encode(bytes),"isBinary":true,"isImage":!kind.starts_with("font/"),"mimeType":kind}),
        );
    }
    if bytes.iter().take(8192).any(|b| *b == 0) || !preview && is_binary_name(&file.leaf) {
        return Err(BINARY);
    }
    if v.size > 512 * 1024 {
        return Err(LARGE);
    }
    let text = String::from_utf8_lossy(bytes);
    if preview {
        return Ok(json!({"content":text,"isBinary":false}));
    }
    let len = text.len();
    let truncated = len > 512 * 1024;
    let content = if truncated {
        String::from_utf8_lossy(&text.as_bytes()[..512 * 1024])
    } else {
        text
    };
    Ok(
        json!({"worktree":file.worktree,"relativePath":file.path,"content":content,"truncated":truncated,"byteLength":len}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expiring_a_grant_at_its_deadline_keeps_later_grants() {
        let mut state = Connection::default();
        let now = Instant::now();
        let make = |until| Lease {
            item: 0,
            version: Version {
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
            },
            digest: digest::digest(&SHA256, b""),
            until,
        };
        let expired = Uuid::new_v4();
        let valid = Uuid::new_v4();
        state.leases.insert(expired, make(now));
        state.leases.insert(valid, make(now + TTL));
        state.expire(now);
        assert!(!state.leases.contains_key(&expired));
        assert!(state.leases.contains_key(&valid));
        state.expire(now + TTL);
        assert!(state.leases.is_empty());
    }
}
