use super::{bad, child, identity, safe};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Read, Write},
};

pub(super) const MARKER: &str = ".ruca-managed-skill-v1";
pub(super) struct Bundle {
    pub name: String,
    pub description: String,
    pub hash: String,
    pub files: BTreeMap<String, Vec<u8>>,
}
pub(super) fn read(dir: &Dir, name: &str, limit: usize) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = dir.open_with(name, &options)?;
    let meta = file.metadata()?;
    super::real(&meta)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > limit as u64 {
        return Err(bad("Expected a bounded single-link regular skill file"));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(bad("Skill file size limit exceeded"));
    }
    Ok(bytes)
}
fn walk(
    dir: &Dir,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    size: &mut usize,
    count: &mut usize,
    managed: bool,
) -> io::Result<()> {
    let mut names = HashSet::new();
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| bad("Skill paths must be UTF-8"))?;
        if prefix.is_empty() && name == MARKER && managed {
            continue;
        }
        *count += 1;
        if *count > 256 {
            return Err(bad("Skill bundle exceeds 256 entries"));
        }
        if !safe(&name) || !names.insert(name.to_ascii_lowercase()) {
            return Err(bad("Unsafe, hidden or duplicate skill path"));
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if path.len() > 768 || path.split('/').count() > 12 {
            return Err(bad("Skill path length or depth limit exceeded"));
        }
        let meta = dir.symlink_metadata(&name)?;
        super::real(&meta)?;
        if meta.is_dir() {
            let opened = child(dir, &name)?;
            let id = identity(&opened)?;
            let before = files.len();
            walk(&opened, &path, files, size, count, false)?;
            if before == files.len() {
                return Err(bad("Skill bundles cannot contain empty directories"));
            }
            if identity(&child(dir, &name)?)? != id {
                return Err(bad("Skill directory changed while reading"));
            }
        } else if meta.is_file() {
            let bytes = read(dir, &name, 1024 * 1024)?;
            *size += bytes.len();
            if *size > 4 * 1024 * 1024 {
                return Err(bad("Skill bundle exceeds 4 MiB"));
            }
            files.insert(path, bytes);
        } else {
            return Err(bad("Skill bundles cannot contain links or special files"));
        }
    }
    Ok(())
}
fn frontmatter(markdown: &[u8]) -> io::Result<(String, String)> {
    let text = std::str::from_utf8(markdown).map_err(|_| bad("SKILL.md must be UTF-8"))?;
    if text.contains('\0') {
        return Err(bad("Invalid SKILL.md"));
    }
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    if lines.next() != Some("---") {
        return Err(bad("SKILL.md must start with YAML frontmatter"));
    }
    let mut values = BTreeMap::new();
    let mut closed = false;
    while let Some(line) = lines.next() {
        if line == "---" {
            closed = true;
            break;
        }
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        if !matches!(key, "name" | "description") {
            continue;
        }
        let raw = raw.trim();
        let value = if matches!(raw, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            let mut fields = Vec::new();
            while lines
                .peek()
                .is_some_and(|l| l.starts_with([' ', '\t']) || l.is_empty())
            {
                fields.push(lines.next().unwrap().trim())
            }
            fields.join(" ")
        } else if let Some(v) = raw.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            v.to_owned()
        } else if let Some(v) = raw.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
            v.replace("''", "'")
        } else {
            raw.to_owned()
        };
        if values.insert(key, value).is_some() {
            return Err(bad("Duplicate SKILL.md metadata field"));
        }
    }
    let name = values.remove("name").unwrap_or_default();
    let description = values
        .remove("description")
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !closed
        || !super::skill_name(&name)
        || description.is_empty()
        || description.len() > 4096
        || description.chars().any(char::is_control)
    {
        return Err(bad(
            "SKILL.md requires a lowercase skill name and a bounded description",
        ));
    }
    Ok((name, description))
}

impl Bundle {
    pub fn load(dir: &Dir, managed: bool) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        walk(dir, "", &mut files, &mut 0, &mut 0, managed)?;
        Self::from_files(files)
    }
    pub(super) fn from_files(files: BTreeMap<String, Vec<u8>>) -> io::Result<Self> {
        let (name, description) = frontmatter(
            files
                .get("SKILL.md")
                .ok_or_else(|| bad("Missing SKILL.md"))?,
        )?;
        let mut hash = Sha256::new();
        hash.update(super::package::HEADER);
        for (path, data) in &files {
            for field in [path.as_bytes(), data.as_slice()] {
                hash.update((field.len() as u64).to_be_bytes());
                hash.update(field);
            }
        }
        Ok(Self {
            name,
            description,
            files,
            hash: format!("sha256:{:x}", hash.finalize()),
        })
    }
    pub fn info(&self) -> Value {
        json!({"name":self.name,"description":self.description,"sha256":self.hash,"fileCount":self.files.len(),"bytes":self.files.values().map(Vec::len).sum::<usize>()})
    }
    pub(super) fn write_files(&self, dir: &Dir) -> io::Result<()> {
        for (path, data) in &self.files {
            let mut parent = dir.try_clone()?;
            let mut parts = path.split('/').peekable();
            while let Some(name) = parts.next() {
                if parts.peek().is_none() {
                    let mut file = parent.open_with(
                        name,
                        OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .follow(FollowSymlinks::No),
                    )?;
                    file.write_all(data)?;
                    file.sync_all()?;
                } else {
                    super::mkdir(&parent, name)?;
                    parent = child(&parent, name)?;
                }
            }
        }
        Ok(())
    }
    pub fn write(&self, dir: &Dir, claim: &str) -> io::Result<()> {
        self.write_files(dir)?;
        let mut marker = dir.open_with(
            MARKER,
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .follow(FollowSymlinks::No),
        )?;
        marker.write_all(format!("{claim}\n{}\n", self.hash).as_bytes())?;
        marker.sync_all()?;
        Ok(())
    }
}
