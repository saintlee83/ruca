//! Optional, individual text files Git would not include. Selection is per
//! chat, never a glob or a whole folder, and saving a blob hashes only the
//! bytes checked here. Git is never asked to reopen the selected path.
use super::*;

const MOST: usize = 32;
const LIMIT: u64 = 1024 * 1024;

fn private() -> io::Error {
    invalid(
        "Choose a non-sensitive UTF-8 text file up to 1 MiB. Hidden paths, keys, tokens, credentials, binary files and links cannot be added.",
    )
}

fn allowed(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let banned = [
        "password",
        "credential",
        "passwd",
        "secret",
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        "token",
        "keychain",
        "kubeconfig",
        "private_key",
        "private-key",
        "auth.",
        "cookies",
        "known_hosts",
        "authorized_keys",
        "api_key",
        "api-key",
    ];
    if path.len() > 1024
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || crate::redact::shown(&path) != path
        || path.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.ends_with([' ', '.'])
                || matches!(part, "key" | "keys" | "env" | "auth")
                || part.starts_with("env.")
                || part.ends_with(".env")
                || banned.iter().any(|text| part.contains(text))
        })
    {
        return false;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "txt"
            | "md"
            | "rst"
            | "html"
            | "css"
            | "scss"
            | "xml"
            | "csv"
            | "json"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "rs"
            | "go"
            | "py"
            | "java"
            | "kt"
            | "swift"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cs"
            | "rb"
            | "sh"
            | "toml"
            | "yaml"
            | "yml"
            | "sql"
            | "vue"
            | "svelte"
            | "dart"
            | "php"
    )
}

fn clean(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    if bytes.len() as u64 > LIMIT || text.contains('\0') {
        return false;
    }
    let normalized = text
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    if crate::redact::shown(text) != normalized.trim() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    let markers = [
        "private key",
        "password",
        "passwd",
        "secret",
        "authorization",
        "bearer ",
        "credential",
        "api_key",
        "apikey",
        "api-key",
        "access_key",
        "accesskey",
        "access-key",
        "access_token",
        "refresh_token",
        "session_token",
        "token=",
        "token:",
        "token\"",
        "clientkey",
        "ghp_",
        "github_pat_",
        "sk-",
        "xoxb-",
        "akia",
        "-----begin",
    ];
    !markers.iter().any(|marker| lower.contains(marker))
}

fn validate(file: &Additional) -> io::Result<()> {
    if !allowed(&file.path)
        || file.module.as_ref().is_some_and(|root| {
            root.is_empty()
                || !file
                    .path
                    .strip_prefix(root)
                    .is_some_and(|path| path.starts_with('/'))
        })
    {
        return Err(private());
    }
    Ok(())
}

struct Saved {
    bytes: Vec<u8>,
    rights: Rights,
    folders: BTreeMap<Vec<u8>, Found>,
}

impl Snapshots {
    /// No selection is inferred from a past snapshot. Revoking a grant keeps a
    /// new plan from reading or putting back that part of an old snapshot.
    pub fn include(&mut self, files: &[Additional]) -> io::Result<()> {
        if files.len() > MOST {
            return Err(invalid("Choose up to 32 additional files."));
        }
        let mut chosen = BTreeSet::new();
        for file in files {
            validate(file)?;
            if !chosen.insert(file.path.to_lowercase()) {
                return Err(invalid("An additional file was selected more than once."));
            }
        }
        self.additional = files.iter().cloned().collect();
        Ok(())
    }

    pub fn review_file(&self, file: &Path) -> io::Result<Additional> {
        let name = file
            .strip_prefix(&self.folder)
            .or_else(|_| {
                crate::simplified_path(file).strip_prefix(crate::simplified_path(&self.folder))
            })
            .map_err(|_| invalid("Choose a file inside this workspace."))?;
        if name
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(private());
        }
        let path = name
            .iter()
            .map(|part| part.to_str().ok_or_else(private))
            .collect::<io::Result<Vec<_>>>()?
            .join("/");
        if !allowed(&path) {
            return Err(private());
        }
        let module = self.module(&path)?;
        let selected = Additional { path, module };
        self.selected(&selected)?
            .ok_or_else(|| invalid("Choose an existing file."))?;
        Ok(selected)
    }

    fn module(&self, file: &str) -> io::Result<Option<String>> {
        let entries = run(
            self.user()?.args(["ls-files", "--stage", "-z"]),
            &[],
            self.until,
        )?;
        for row in paths(&entries).filter(|line| line.starts_with(b"160000 ")) {
            if let Some(tab) = row.iter().position(|b| *b == b'\t') {
                let root = &row[tab + 1..];
                if file
                    .as_bytes()
                    .strip_prefix(root)
                    .is_some_and(|part| part.starts_with(b"/"))
                {
                    return Ok(Some(
                        std::str::from_utf8(root).map_err(|_| private())?.to_owned(),
                    ));
                }
            }
        }
        Ok(None)
    }

    fn selected(&self, extra: &Additional) -> io::Result<Option<Saved>> {
        validate(extra)?;
        let path = extra.path.as_bytes();
        if let Some(module) = &extra.module {
            if self.module(&extra.path)?.as_ref() != Some(module)
                || !self
                    .dir
                    .symlink_metadata(Path::new(module).join(".git"))
                    .is_ok_and(|meta| meta.is_file() || meta.is_dir())
            {
                return Err(invalid(
                    "A linked submodule changed. Review the additional files again.",
                ));
            }
        } else if !output(
            self.user()?.args(["check-ignore", "-q", "--", &extra.path]),
            &[],
            self.until,
        )?
        .1
        {
            return Err(invalid(
                "One additional file is no longer ignored. Remove it from the extra files list.",
            ));
        }
        let mut walk = Walk {
            dir: &self.dir,
            way: vec![],
            folders: BTreeMap::new(),
            until: self.until,
            module: extra.module.as_deref().map(str::as_bytes),
        };
        match walk.look(path)? {
            Found::Gone => return Ok(None),
            Found::Leave => return Err(private()),
            Found::Take(size, _) if size > LIMIT => return Err(private()),
            Found::Take(..) => (),
        }
        let at = walk.at();
        let meta = at.symlink_metadata(name(path))?;
        if !meta.is_file() || meta.is_symlink() {
            return Err(private());
        }
        let file = access::open(at, name(path))?;
        if access::open_to_others(&file, self.until) || !file.metadata()?.is_file() {
            return Err(private());
        }
        #[cfg(unix)]
        {
            if cap_fs_ext::MetadataExt::nlink(&file.metadata()?) != 1 {
                return Err(private());
            }
        }
        let rights = Rights::of(&file)?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if !clean(&bytes) {
            return Err(private());
        }
        Ok(Some(Saved {
            bytes,
            rights,
            folders: walk.folders,
        }))
    }

    pub(super) fn add_selected(
        &self,
        files: &BTreeSet<Additional>,
        modes: &mut Vec<u8>,
    ) -> io::Result<()> {
        let mut update = vec![];
        for file in files {
            let Some(saved) = self.selected(file)? else {
                continue;
            };
            let id = self.line(&["hash-object", "-w", "--stdin"], &saved.bytes)?;
            let mode = if saved.rights.mode & 0o100 == 0 {
                "100644"
            } else {
                "100755"
            };
            update.extend(format!("{mode} {id}\t{}\0", file.path).as_bytes());
            note_rights(modes, file.path.as_bytes(), saved.rights);
            for (path, record) in saved.folders {
                if let Found::Take(_, rights) = record {
                    note_rights(modes, &path, rights);
                }
            }
        }
        if !update.is_empty() {
            self.ask(
                &["update-index", "--add", "--replace", "-z", "--index-info"],
                &update,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_extra_path_cannot_select_a_tree_secret_or_binary() {
        for path in [
            "../a.txt",
            "a/.env",
            "folder/.hidden.txt",
            "private-key.txt",
            "a/credentials.json",
            "tokens.md",
            "k.pem",
            "a/../b.txt",
            "a/.git/config",
            "file:stream.md",
            "a\\x.rs",
            "docs/",
        ] {
            assert!(!allowed(path), "{path}");
        }
        assert!(allowed("out/notes.txt"));
        assert!(clean(b"First line\r\nSecond line"));
        for bytes in [
            b"binary\0file".as_slice(),
            b"api_key=fake",
            b"Bearer fake",
            b"password = test",
        ] {
            assert!(!clean(bytes));
        }
    }
}
