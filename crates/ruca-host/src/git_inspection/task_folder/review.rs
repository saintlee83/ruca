//! Collapse index and working tree rows into the member's porcelain-style
//! status. The opaque token is tied to this host, registration and checkout.
use super::*;
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::Metadata;
use ruca_workspace::index::status::{
    self,
    lines::{self, Input},
};
use std::{collections::BTreeMap, fmt::Write, io::ErrorKind, sync::Arc};

/// A diff renders the exact buffers and Git objects used for its review.
/// Only the requested working file is kept, and never across requests.
#[derive(Default)]
pub(super) struct Preview {
    pub head: Option<git2::Oid>,
    pub index: Option<(git2::Oid, u32)>,
    pub working: Option<Arc<[u8]>>,
    pub working_mode: Option<u32>,
}

pub(super) struct Review {
    pub row: Value,
    pub preview: Preview,
}

struct Scope<'a> {
    member: &'a Member,
    nested: &'a [PathBuf],
    blocked: Vec<Handle>,
}

impl<'a> Scope<'a> {
    fn new(member: &'a Member, nested: &'a [PathBuf]) -> Result<Self, Fault> {
        let blocked = nested
            .iter()
            .map(|p| identity(p))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            member,
            nested,
            blocked,
        })
    }
    fn leaf(&self, name: &str) -> Result<Option<Metadata>, Fault> {
        let share = &self.member.pin.share;
        let full = share.path.join(path(name)?);
        if self.nested.iter().any(|root| full.starts_with(root))
            || !name.split('/').all(files::valid_edit_name)
        {
            return Err(DENIED);
        }
        let mut dir = share.root.try_clone().map_err(|_| DENIED)?;
        let mut pieces = name.split('/').peekable();
        while let Some(part) = pieces.next() {
            let meta = match dir.symlink_metadata(part) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                _ => return Err(DENIED),
            };
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                return Err(DENIED);
            }
            if pieces.peek().is_none() {
                return (meta.is_file() && meta.nlink() == 1)
                    .then_some(Some(meta))
                    .ok_or(DENIED);
            }
            dir = dir.open_dir_nofollow(part).map_err(|_| DENIED)?;
            files::check_child(&dir, &self.blocked, &self.member.protected)?;
        }
        Err(INVALID)
    }
    fn working(&self, name: &str, remaining: usize) -> Result<Option<Arc<[u8]>>, Fault> {
        self.leaf(name)?;
        let allowed = |dir: &cap_std::fs::Dir| {
            files::check_child(dir, &self.blocked, &self.member.protected).is_ok()
        };
        match lines::working(&self.member.pin.share.root, name, remaining, &allowed) {
            Input::Bytes(data) => Ok(Some(data)),
            Input::Missing => Ok(None),
            Input::Large => Err(LARGE),
            _ => Err(DENIED),
        }
    }
    fn token(
        &self,
        key: &hmac::Key,
        view: &Value,
        index: &[u8; 32],
        target: Option<&str>,
        preview: &mut Preview,
    ) -> Result<String, Fault> {
        let mut signature = hmac::Context::with_key(key);
        signature.update(self.member.folder_generation.as_bytes());
        signature.update(self.member.member_generation.as_bytes());
        signature.update(
            &self
                .member
                .attachment
                .attached_at
                .ok_or(DENIED)?
                .to_be_bytes(),
        );
        signature.update(index);
        if let Some(id) = preview.head {
            signature.update(id.as_bytes())
        }
        signature.update(&serde_json::to_vec(view).map_err(|_| BAD)?);
        let mut remaining = 16 * 1024 * 1024;
        for row in view["changes"].as_array().ok_or(BAD)? {
            if row["unstaged"] != true {
                continue;
            }
            let name = row["path"].as_str().ok_or(BAD)?;
            let Some(meta) = self.leaf(name)? else {
                signature.update(b"missing");
                continue;
            };
            let modified = meta.modified().map_err(|_| BAD)?.into_std();
            signature.update(&meta.len().to_be_bytes());
            signature.update(&meta.ino().to_be_bytes());
            #[cfg(unix)]
            let working_mode: u32 = {
                use cap_std::fs::PermissionsExt;
                if meta.permissions().mode() & 0o100 == 0 {
                    0o100644
                } else {
                    0o100755
                }
            };
            #[cfg(unix)]
            signature.update(&working_mode.to_be_bytes());
            signature.update(
                &modified
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
                    .to_be_bytes(),
            );
            // A status-only grant does not open working files for previews.
            // With both grants, even a same-length edit to an already dirty
            // file must invalidate the caller's earlier review.
            if target == Some(name) && meta.len() > lines::FILE_LIMIT as u64 {
                return Err(LARGE);
            }
            if self.member.diff && meta.len() <= lines::FILE_LIMIT as u64 {
                if meta.len() > remaining as u64 {
                    return Err(LARGE);
                }
                let bytes = self.working(name, remaining)?.ok_or(CHANGED)?;
                if bytes.len() as u64 != meta.len() {
                    return Err(CHANGED);
                }
                remaining -= bytes.len();
                signature.update(&bytes);
                if target == Some(name) {
                    preview.working = Some(bytes);
                    #[cfg(unix)]
                    {
                        preview.working_mode = Some(working_mode);
                    }
                    #[cfg(not(unix))]
                    {
                        preview.working_mode = preview.index.map(|(_, mode)| mode);
                    }
                }
            }
        }
        let mut token = String::with_capacity(64);
        for byte in signature.sign().as_ref() {
            write!(&mut token, "{byte:02x}").map_err(|_| BAD)?;
        }
        Ok(token)
    }
}

fn changes(entries: &[Value]) -> Result<Vec<Value>, Fault> {
    let mut rows = BTreeMap::new();
    for entry in entries {
        let name = entry["path"].as_str().ok_or(BAD)?;
        let area = entry["area"].as_str().ok_or(BAD)?;
        let untracked = area == "untracked";
        let row = rows.entry((name, untracked)).or_insert_with(|| {
            json!({
                "path":name,"indexStatus":".","worktreeStatus":".",
                "staged":false,"unstaged":false,"untracked":untracked
            })
        });
        if untracked {
            row["indexStatus"] = "?".into();
            row["worktreeStatus"] = "?".into();
            row["unstaged"] = true.into();
        } else if let Some(conflict) = entry["conflictKind"].as_str() {
            let (a, b) = match conflict {
                "both_modified" => ("U", "U"),
                "both_added" => ("A", "A"),
                "both_deleted" => ("D", "D"),
                "added_by_us" => ("A", "U"),
                "added_by_them" => ("U", "A"),
                "deleted_by_them" => ("U", "D"),
                "deleted_by_us" => ("D", "U"),
                _ => return Err(BAD),
            };
            row["unmerged"] = true.into();
            row["staged"] = true.into();
            row["unstaged"] = true.into();
            row["indexStatus"] = a.into();
            row["worktreeStatus"] = b.into();
        } else {
            let status = match entry["status"].as_str() {
                Some("renamed") => {
                    row["oldPath"] = entry["oldPath"].as_str().ok_or(BAD)?.into();
                    "R"
                }
                Some("added") => "A",
                Some("deleted") => "D",
                Some("modified") => "M",
                _ => return Err(BAD),
            };
            row[area] = true.into();
            row[if area == "staged" {
                "indexStatus"
            } else {
                "worktreeStatus"
            }] = status.into();
        }
    }
    Ok(rows.into_values().collect())
}

impl Member {
    pub(super) fn review(
        &self,
        nested: &[PathBuf],
        key: &hmac::Key,
        target: Option<&str>,
    ) -> Result<Review, Fault> {
        let scope = Scope::new(self, nested)?;
        let repo = self.pin.repository()?;
        let before = lines::snapshot(&repo).map_err(|_| BAD)?;
        let data = status::rows(&repo, false, |name| scope.leaf(name).is_ok()).map_err(|_| BAD)?;
        if data["readError"].is_string() || data["didHitLimit"] == true {
            return Err(BAD);
        }
        let changes = changes(data["entries"].as_array().ok_or(BAD)?)?;
        let mut preview = Preview {
            head: before.0,
            ..Default::default()
        };
        if let Some(name) = target
            && changes.iter().any(|change| change["path"] == name)
        {
            preview.index = repo
                .index()
                .map_err(|_| BAD)?
                .get_path(path(name)?, 0)
                .map(|entry| (entry.id, entry.mode));
        }
        let mut row = self.describe();
        row["branch"] = data["branch"].clone();
        let upstream = &data["upstreamStatus"];
        row["upstream"] = upstream["upstreamName"].clone();
        row["ahead"] = upstream["ahead"].clone();
        row["behind"] = upstream["behind"].clone();
        row["changes"] = Value::Array(changes);
        row["statusToken"] = scope
            .token(key, &row, &before.2, target, &mut preview)?
            .into();
        if lines::snapshot(&self.pin.repository()?).map_err(|_| BAD)? != before {
            return Err(CHANGED);
        }
        Ok(Review { row, preview })
    }
}
