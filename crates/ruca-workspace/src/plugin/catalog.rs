//! A catalog uses a complete directory digest, distinct from the worker
//! snapshot ID. Capture the manifest and modules from those exact bytes.
use super::*;
use sha2::{Digest, Sha256};

pub struct WorkerTree {
    pub manifest: Value,
    pub sources: BTreeMap<String, String>,
    pub hash: String,
    pub files: usize,
    pub bytes: usize,
}
struct Tree {
    manifest: Option<Value>,
    sources: BTreeMap<String, String>,
    digest: Sha256,
    entries: usize,
    files: usize,
    bytes: usize,
    code: usize,
}

impl PluginFolder {
    pub fn catalog_bytes(&self) -> io::Result<Vec<u8>> {
        read_worker_file(&self.0, "orca-catalog.json")
    }
    pub fn catalog_tree(&self) -> io::Result<WorkerTree> {
        let mut tree = Tree {
            manifest: None,
            sources: BTreeMap::new(),
            digest: Sha256::new(),
            entries: 0,
            files: 0,
            bytes: 0,
            code: 0,
        };
        tree.digest.update(b"orca-plugin-tree-v1\0");
        tree.visit(&self.0, "", 0, true)?;
        Ok(WorkerTree {
            manifest: tree
                .manifest
                .ok_or_else(|| invalid("Missing orca-plugin.json"))?,
            sources: tree.sources,
            hash: format!("{:x}", tree.digest.finalize()),
            files: tree.files,
            bytes: tree.bytes,
        })
    }
}
impl Tree {
    fn visit(&mut self, dir: &Dir, prefix: &str, depth: u8, modules: bool) -> io::Result<()> {
        let mut names = Vec::new();
        for entry in dir.entries()? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| invalid("Catalog package paths must be UTF-8"))?;
            if prefix.is_empty() && name == ".git" {
                continue;
            }
            self.entries += 1;
            if self.entries > 2000
                || name.contains(['\\', ':'])
                || name.chars().any(char::is_control)
                || crate::spelling::is_git(name.as_ref())
                || name.ends_with(['.', ' '])
                || name.len() + prefix.len() > 1024
            {
                return Err(invalid("Unsupported catalog package path or entry limit"));
            }
            names.push(name);
        }
        // Sort per directory in UTF-16 order, matching the v2 catalog's
        // locale-independent traversal even for non-BMP file names.
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        for name in names {
            let path = format!("{prefix}{name}");
            let meta = dir.symlink_metadata(&name)?;
            let visible =
                modules && !name.starts_with('.') && !name.eq_ignore_ascii_case("node_modules");
            if meta.is_dir() {
                if depth >= 24 {
                    return Err(invalid("Catalog package exceeds 24 directory levels"));
                }
                self.visit(
                    &open_worker_dir(dir, name.as_ref())?,
                    &format!("{path}/"),
                    depth + 1,
                    visible,
                )?;
                continue;
            }
            if !meta.is_file() {
                return Err(invalid("Catalog packages require regular files"));
            }
            let bytes = read_worker_file(dir, &name)?;
            self.files += 1;
            self.bytes += bytes.len();
            if self.bytes > 50 * 1024 * 1024 {
                return Err(invalid("Catalog package exceeds 50 MiB"));
            }
            for part in [path.as_bytes(), &bytes] {
                self.digest.update((part.len() as u64).to_be_bytes());
                self.digest.update(part);
            }
            if path == "orca-plugin.json" {
                self.manifest = Some(serde_json::from_slice(&bytes)?);
            } else if visible && (name.ends_with(".js") || name.ends_with(".mjs")) {
                self.code += bytes.len();
                if self.sources.len() >= 128 || self.code > 4 * 1024 * 1024 {
                    return Err(invalid("Too many worker modules or source bytes"));
                }
                self.sources.insert(
                    path,
                    String::from_utf8(bytes)
                        .map_err(|_| invalid("Worker modules must be UTF-8"))?,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn tree_digest_follows_directory_order_and_utf16_name_order() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("a"))?;
        fs::create_dir(root.join(".git"))?;
        fs::write(root.join(".git/HEAD"), b"not part of the package")?;
        fs::write(root.join("a/z"), b"x")?;
        fs::write(root.join("a.txt"), [0, 16])?;
        fs::write(root.join("orca-plugin.json"), "{}")?;
        fs::write(root.join("😀"), b"a")?;
        fs::write(root.join("\u{e001}"), b"b")?;
        let (_, folder) = PluginFolder::open_worker(root)?;
        let t = folder.catalog_tree()?;
        assert_eq!(t.files, 5);
        assert_eq!(t.bytes, 7);
        assert_eq!(
            t.hash,
            "ecb5610ff55fb89d3b6ae0496dc33b2158575066af0ab85b50ff80d490a01a40"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("a.txt", root.join("alias"))?;
            assert!(folder.catalog_tree().is_err());
        }
        Ok(())
    }
}
