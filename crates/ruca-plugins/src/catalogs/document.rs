use super::*;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    catalog_version: u32,
    owner: String,
    name: String,
    plugins: Vec<Value>,
}
pub(super) struct Document {
    pub digest: String,
    pub name: String,
    pub owner: String,
    pub skipped: usize,
    pub entries: Vec<Value>,
}

fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}
pub(super) fn slug(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && !matches!(value, "constructor" | "prototype")
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn version(value: &str) -> bool {
    let mut parts = value.split('.');
    value.len() <= 48
        && (0..3).all(|_| {
            parts.next().is_some_and(|v| {
                !v.is_empty()
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && (v == "0" || !v.starts_with('0'))
            })
        })
        && parts.next().is_none()
}

fn project(entry: &Value) -> Option<Value> {
    let id = entry["id"].as_str()?;
    let (publisher, name) = id.split_once('.')?;
    let git = &entry["source"];
    let url = git["url"].as_str()?;
    let suffix = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("https://gitlab.com/"))?;
    let (owner, repo) = suffix.split_once('/')?;
    if !slug(publisher)
        || !slug(name)
        || git["kind"] != "git"
        || !text(git["ref"].as_str()?, 256)
        || !owner.eq_ignore_ascii_case(publisher)
        || !text(repo, 200)
        || matches!(repo, "." | "..")
        || !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    if let Some(path) = git.get("path") {
        let path = path.as_str()?;
        if !text(path, 512)
            || path.contains(['\\', ':'])
            || path.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return None;
        }
    }
    let input = entry["releases"].as_array()?;
    if !(1..=32).contains(&input.len()) {
        return None;
    }
    let mut seen = HashSet::new();
    let mut releases = Vec::new();
    for release in input {
        let release_version = release["version"].as_str()?;
        let commit = release["commit"].as_str()?;
        let content = release["contentHash"].as_str()?;
        let minimum = release["minimumOrca"].as_str()?;
        let execution = release["execution"].as_str()?;
        if !version(release_version)
            || !version(minimum)
            || !hex(commit, 40)
            || !hex(content, 64)
            || !matches!(
                execution,
                "data" | "declarative" | "sandboxed-ui" | "trusted-worker"
            )
            || !seen.insert(release_version)
        {
            return None;
        }
        releases.push(json!({"version":release_version,"commit":commit.to_ascii_lowercase(),
            "contentHash":content.to_ascii_lowercase(),"execution":execution,"minimumOrca":minimum}));
    }
    Some(json!({"id":id,"releases":releases}))
}
impl Document {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > 1024 * 1024 {
            return Err(invalid("Catalog exceeds 1 MiB"));
        }
        let raw: Source = serde_json::from_slice(bytes)?;
        if raw.catalog_version != 2
            || !text(&raw.name, 128)
            || !text(&raw.owner, 128)
            || raw.plugins.len() > 2048
        {
            return Err(invalid(
                "Choose an Orca v2 catalog with at most 2048 entries",
            ));
        }
        let mut known = HashSet::new();
        let entries = raw
            .plugins
            .iter()
            .filter_map(project)
            .filter(|v| known.insert(v["id"].clone()))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return Err(invalid("Catalog has no supported Git release entries"));
        }
        Ok(Self {
            digest: format!("sha256:{:x}", Sha256::digest(bytes)),
            name: raw.name,
            owner: raw.owner,
            skipped: raw.plugins.len() - entries.len(),
            entries,
        })
    }
    pub fn summary(&self) -> Value {
        json!({"name":self.name,"owner":self.owner,"approvalFingerprint":self.digest,"entries":self.entries.len(),"skipped":self.skipped})
    }
    pub fn page(&self, offset: usize, limit: usize) -> io::Result<Value> {
        if !(1..=50).contains(&limit) || offset > self.entries.len() {
            return Err(invalid("Invalid plugin catalog page"));
        }
        let end = (offset + limit).min(self.entries.len());
        let mut result = self.summary();
        result["plugins"] = json!(&self.entries[offset..end]);
        result["nextOffset"] = json!((end < self.entries.len()).then_some(end));
        Ok(result)
    }
}
