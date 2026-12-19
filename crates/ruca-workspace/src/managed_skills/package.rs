//! The transfer encoding uses the same ordered length-prefixed fields as the
//! owner's SHA-256. Decode and validate the entire tree before creating files.
use super::{Bundle, Project, Store, Value, Workspace, bad, change, io, open_path, safe};
use std::{collections::BTreeMap, path::Path};

pub(super) const HEADER: &[u8] = b"ruca-managed-skill-v1\0";
pub const MAX_PACKAGE: usize = HEADER.len() + 4 * 1024 * 1024 + 256 * (768 + 16);

pub struct Package(pub(super) Bundle);

fn field<'a>(data: &mut &'a [u8], max: usize) -> io::Result<&'a [u8]> {
    let error = || bad("Invalid skill package field");
    let (len, rest) = data.split_first_chunk::<8>().ok_or_else(error)?;
    let n = usize::try_from(u64::from_be_bytes(*len)).map_err(|_| error())?;
    if n > max {
        return Err(error());
    }
    let (value, tail) = rest.split_at_checked(n).ok_or_else(error)?;
    *data = tail;
    Ok(value)
}

impl Package {
    pub fn read(path: &Path) -> io::Result<Self> {
        Bundle::load(&open_path(path)?.1, false).map(Self)
    }
    pub fn info(&self) -> Value {
        self.0.info()
    }
    pub fn hash(&self) -> &str {
        &self.0.hash
    }
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for (path, data) in &self.0.files {
            for field in [path.as_bytes(), data.as_slice()] {
                out.extend_from_slice(&(field.len() as u64).to_be_bytes());
                out.extend_from_slice(field);
            }
        }
        out
    }
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() > MAX_PACKAGE {
            return Err(bad("Skill package is too large"));
        }
        let mut cursor = data
            .strip_prefix(HEADER)
            .ok_or_else(|| bad("Invalid skill package version"))?;
        let mut files = BTreeMap::<String, Vec<u8>>::new();
        let mut names = BTreeMap::new();
        let mut bytes = 0;
        while !cursor.is_empty() {
            let path = std::str::from_utf8(field(&mut cursor, 768)?).map_err(io::Error::other)?;
            if path.split('/').count() > 12
                || files
                    .last_key_value()
                    .is_some_and(|(key, _)| key.as_str() >= path)
            {
                return Err(bad("Expected a sorted, unique skill tree"));
            }
            let mut parent = String::new();
            for part in path.split('/') {
                if !safe(part) {
                    return Err(bad("Unsafe skill entry"));
                }
                if !parent.is_empty() {
                    parent.push('/');
                }
                parent.push_str(part);
                let prior = names
                    .entry(parent.to_ascii_lowercase())
                    .or_insert_with(|| parent.clone());
                if prior != &parent || files.contains_key(&parent) || names.len() > 256 {
                    return Err(bad("Duplicate, overlapping or excessive skill entries"));
                }
            }
            let content = field(&mut cursor, 1024 * 1024)?;
            bytes += content.len();
            if bytes > 4 * 1024 * 1024 {
                return Err(bad("Skill bundle exceeds 4 MiB"));
            }
            files.insert(path.into(), content.to_vec());
        }
        Bundle::from_files(files).map(Self)
    }
    pub fn install(
        &self,
        store: &Store,
        target: &(Project, Workspace),
        hash: &str,
        expected: Option<&str>,
    ) -> io::Result<Value> {
        if hash != self.hash() {
            return Err(bad("Bundle does not match the inspected SHA-256"));
        }
        change(store, target, self.name(), expected, Some(&self.0))
    }
}

impl Package {
    /// Extract an already checked bundle without publishing an ownership marker.
    pub fn export(&self, path: &Path) -> io::Result<()> {
        let dest = std::path::absolute(path)?;
        let name = dest
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| safe(s))
            .ok_or_else(|| bad("Choose a new, portable directory name"))?;
        let (parent_path, parent) =
            open_path(dest.parent().ok_or_else(|| bad("Missing export parent"))?)?;
        if super::exists(&parent, name)? {
            return Err(bad("The export destination already exists"));
        }
        let scratch = tempfile::Builder::new()
            .prefix(".ruca-export-")
            .tempdir_in(&parent_path)?;
        let (_, stage) = open_path(scratch.path())?;
        stage.create_dir("bundle")?;
        let root = super::child(&stage, "bundle")?;
        self.0.write_files(&root)?;
        if Bundle::load(&root, false)?.hash != self.hash() {
            return Err(bad("The prepared export changed"));
        }
        drop(root);
        if super::identity(&super::absolute_dir(&parent_path)?)? != super::identity(&parent)? {
            return Err(bad("The export parent changed"));
        }
        crate::file_import::publish_prepared_directory(&stage, "bundle", &parent, name)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn package(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for &(path, data) in entries {
            for field in [path.as_bytes(), data] {
                out.extend_from_slice(&(field.len() as u64).to_be_bytes());
                out.extend_from_slice(field);
            }
        }
        out
    }
    const DOC: &[u8] = b"---\nname: tool\ndescription: example\n---\n";
    #[test]
    fn package_hash_and_export_match_the_original_tree() -> io::Result<()> {
        use sha2::{Digest, Sha256};
        let bytes = package(&[("SKILL.md", DOC), ("data/x", b"\x00\xff")]);
        let p = Package::decode(&bytes)?;
        assert_eq!(p.hash(), format!("sha256:{:x}", Sha256::digest(&bytes)));
        assert_eq!(bytes, p.encode());
        let tmp = tempfile::tempdir()?;
        let target = tmp.path().join("tool");
        p.export(&target)?;
        assert_eq!(Package::read(&target)?.hash(), p.hash());
        assert!(p.export(&target).is_err());
        assert!(!target.join(super::super::MARKER).exists());
        Ok(())
    }
    #[test]
    fn rejects_invalid_lengths_duplicate_names_and_unsafe_paths() {
        for name in [
            "../out",
            "test/../../x",
            "NUL.txt",
            "x\\y",
            "x/.git/q",
            "X/",
            "a//b",
            "SKILL.md",
            "skill.md",
            "SKILL.md/x",
        ] {
            assert!(
                Package::decode(&package(&[("SKILL.md", DOC), (name, b"bad")])).is_err(),
                "{name}"
            );
        }
        assert!(
            Package::decode(&package(&[("SKILL.md", DOC), ("X/a", DOC), ("x/b", DOC)])).is_err()
        );
        let mut truncated = package(&[("SKILL.md", DOC)]);
        truncated.pop();
        assert!(Package::decode(&truncated).is_err());
        truncated[HEADER.len()..HEADER.len() + 8].fill(255);
        assert!(Package::decode(&truncated).is_err());
    }
}
