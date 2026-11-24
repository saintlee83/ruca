use super::*;
use serde_json::{Map, Number};

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// The public manifest digest uses JSON.stringify after sorting object keys using
// JavaScript string order. Integer-index keys are enumerated first by JSON.stringify.
fn index(key: &str) -> Option<u32> {
    let n = key.parse::<u32>().ok()?;
    (n != u32::MAX && n.to_string() == key).then_some(n)
}

pub(super) fn encode(value: &Value, out: &mut Vec<u8>) -> io::Result<()> {
    match value {
        Value::Object(fields) => {
            out.push(b'{');
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_by(|(a, _), (b, _)| match (index(a), index(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => a.encode_utf16().cmp(b.encode_utf16()),
            });
            for (i, (key, val)) in entries.into_iter().enumerate() {
                if i != 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key)?;
                out.push(b':');
                encode(val, out)?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(b',');
                }
                encode(item, out)?;
            }
            out.push(b']');
        }
        Value::Number(n) => {
            let number = Number::as_f64(n).ok_or_else(|| invalid("Invalid manifest number"))?;
            out.extend_from_slice(ryu_js::Buffer::new().format_finite(number).as_bytes());
        }
        other => serde_json::to_writer(out, other)?,
    }
    Ok(())
}

pub(super) fn hash_manifest(manifest: &Value) -> io::Result<String> {
    let mut fields: Map<_, _> = manifest
        .as_object()
        .ok_or_else(|| invalid("Expected a migration manifest"))?
        .clone();
    let expected = fields
        .remove("manifestSha256")
        .ok_or_else(|| invalid("Missing manifestSha256"))?;
    let mut bytes = Vec::new();
    encode(&Value::Object(fields), &mut bytes)?;
    let actual = digest(&bytes);
    if expected.as_str() != Some(actual.as_str()) {
        return Err(invalid("Migration manifest SHA-256 mismatch"));
    }
    Ok(actual)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Manifest {
    pub version: u32,
    pub migration_id: String,
    pub created_at: String,
    pub source: Value,
    pub payload: Payload,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Payload {
    pub repositories: Vec<Repo>,
    pub project_groups: Vec<GroupRow>,
    pub folder_workspaces: Vec<Folder>,
    #[serde(default)]
    pub dormant_state: Option<Dormant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Repo {
    pub id: String,
    pub path: PathBuf,
    pub display_name: String,
    pub kind: Option<ProjectKind>,
    pub project_group_id: Option<String>,
    pub project_group_order: Option<i64>,
    #[serde(default)]
    pub symlink_paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Folder {
    pub id: String,
    pub name: String,
    pub folder_path: PathBuf,
    pub project_group_id: String,
    #[serde(default)]
    pub is_archived: bool,
    pub sort_order: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GroupRow {
    pub id: String,
    pub name: String,
    pub parent_group_id: Option<String>,
    pub parent_path: Option<PathBuf>,
    pub is_collapsed: bool,
    pub tab_order: f64,
    pub color: Option<String>,
    pub created_from: Option<crate::groups::CreatedFrom>,
    pub created_at: Option<u64>,
    pub updated_at: Option<u64>,
    pub root_project_order: Option<f64>,
    pub hook_settings: Option<crate::groups::policy::HookSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Dormant {
    pub version: u32,
    #[serde(default)]
    pub terminal_scrollback_snapshots: Vec<Snapshot>,
    pub automation_run_history: Option<Content>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Content {
    pub sha256: String,
    pub byte_length: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    #[serde(rename = "ref")]
    pub reference: String,
    pub tab_id: String,
    pub leaf_id: String,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Blob {
    pub blob_kind: String,
    pub key: String,
    #[serde(flatten)]
    pub content: Content,
}

pub(super) fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

impl Blob {
    pub fn validate(&self) -> io::Result<()> {
        let key = self.key.as_str();
        let (valid, max) = match self.blob_kind.as_str() {
            "terminal-restore-hints" => (key == "migration", 4),
            "automation-run-history" => (key == "migration", 64),
            "shell-history" => (
                key.split_once('-').is_some_and(|(id, shell)| {
                    hex(id, 16) && matches!(shell, "zsh" | "bash" | "fish")
                }),
                64,
            ),
            "terminal-history" => (hex(key, 16), 16),
            "agent-session-records" => (
                key.len() <= 128
                    && key
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && key.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                    })
                    && !matches!(key, "nul" | "prn" | "aux" | "con")
                    && !(key.len() == 4
                        && (key.starts_with("com") || key.starts_with("lpt"))
                        && key.as_bytes()[3].is_ascii_digit()),
                64,
            ),
            _ => return Err(invalid("Unknown migration blob kind")),
        };
        if !valid
            || !hex(&self.content.sha256, 64)
            || !(1..=max * 1024 * 1024).contains(&self.content.byte_length)
        {
            return Err(invalid("Invalid migration blob descriptor"));
        }
        Ok(())
    }
}

pub(super) fn blob_inventory(commit: &Value) -> io::Result<BTreeMap<BlobKey, Content>> {
    let expected: Vec<Blob> = match commit.get("expectedBlobs") {
        Some(v) if v.as_array().is_some_and(|items| items.len() > 1024) => {
            return Err(invalid("Too many expected migration blobs"));
        }
        Some(v) => serde_json::from_value(v.clone())?,
        None => Vec::new(),
    };
    let mut inventory = BTreeMap::new();
    for blob in expected {
        blob.validate()?;
        if inventory
            .insert((blob.blob_kind, blob.key), blob.content)
            .is_some()
        {
            return Err(invalid("Duplicate expected migration blob"));
        }
    }
    Ok(inventory)
}
