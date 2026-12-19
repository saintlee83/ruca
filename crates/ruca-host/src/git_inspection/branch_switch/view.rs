//! Git checks and updates the worktree using a private, sanitized Git directory. The caller
//! publishes the verified HEAD, index and reflog through the real pinned directory handles.
use super::*;
use std::{
    fs,
    process::{Command, Stdio},
};

pub(in crate::git_inspection) struct View {
    common: tempfile::TempDir,
    git: PathBuf,
    work: StableDir,
}

pub(in crate::git_inspection) struct StableDir {
    pub(in crate::git_inspection) path: PathBuf,
    #[cfg(windows)]
    _leases: Vec<std::fs::File>,
}
impl StableDir {
    pub(in crate::git_inspection) fn open(real: &Path, file: &fs::File) -> Result<Self, Fault> {
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                file.as_raw_fd()
            ))
        };
        #[cfg(target_os = "macos")]
        let path = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata().map_err(|_| DENIED)?;
            PathBuf::from(format!("/.vol/{}/{}", m.dev(), m.ino()))
        };
        #[cfg(windows)]
        let (path, leases) = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let mut leases = Vec::new();
            for p in real.ancestors().collect::<Vec<_>>().into_iter().rev() {
                let f = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(p)
                    .map_err(|_| DENIED)?;
                let m = f.metadata().map_err(|_| DENIED)?;
                if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(DENIED);
                }
                leases.push(f);
            }
            (real.to_owned(), leases)
        };
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        return Err(LOCAL);
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            let pinned =
                Handle::from_file(file.try_clone().map_err(|_| DENIED)?).map_err(|_| DENIED)?;
            if identity(real)? != pinned || identity(&path)? != pinned {
                return Err(DENIED);
            }
            Ok(Self {
                path,
                #[cfg(windows)]
                _leases: leases,
            })
        }
    }
}

impl View {
    pub(in crate::git_inspection) fn open(
        pin: &Pinned,
        repo: &Repository,
        store: &Store,
        branches: [(&str, Oid); 2],
    ) -> Result<Self, Fault> {
        let mut private = tempfile::Builder::new();
        private.prefix("branch-switch-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            private.permissions(fs::Permissions::from_mode(0o700));
        }
        let common = private.tempdir_in(store.profile_dir()).map_err(|_| BAD)?;
        let root = common.path();
        for dir in ["objects", "info", "hooks", "logs"] {
            fs::create_dir(root.join(dir)).map_err(|_| BAD)?;
        }
        let config = repo.config().map_err(|_| LOCAL)?;
        let read = |key: &str| match config.get_string(key) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(_) => Err(LOCAL),
        };
        for flag in [
            "core.sparsecheckout",
            "core.splitindex",
            "extensions.worktreeconfig",
        ] {
            match config.get_bool(flag) {
                Ok(false) => (),
                Err(e) if e.code() == git2::ErrorCode::NotFound => (),
                _ => return Err(LOCAL),
            }
        }
        if read("extensions.refstorage")?.is_some_and(|r| !r.eq_ignore_ascii_case("files"))
            || read("core.attributesfile")?.is_some()
        {
            return Err(LOCAL);
        }
        let sha256 = repo.object_format() == git2::ObjectFormat::Sha256;
        let mut cfg = format!(
            "[core]\nrepositoryformatversion = {}\nbare = false\nlogallrefupdates = true\n",
            u8::from(sha256)
        );
        for flag in ["filemode", "ignorecase", "precomposeunicode"] {
            match config.get_bool(&format!("core.{flag}")) {
                Ok(v) => cfg.push_str(&format!("{flag} = {v}\n")),
                Err(e) if e.code() == git2::ErrorCode::NotFound => (),
                _ => return Err(LOCAL),
            }
        }
        for (key, valid) in [
            ("autocrlf", &["true", "false", "input"][..]),
            ("eol", &["lf", "crlf", "native"][..]),
        ] {
            if let Some(v) = read(&format!("core.{key}"))? {
                let v = v.to_ascii_lowercase();
                if !valid.contains(&v.as_str()) {
                    return Err(LOCAL);
                }
                cfg.push_str(&format!("{key} = {v}\n"));
            }
        }
        if sha256 {
            cfg.push_str("[extensions]\nobjectformat = sha256\n");
        }
        fs::write(root.join("config"), cfg).map_err(|_| BAD)?;
        fs::write(root.join("HEAD"), format!("ref: {}\n", branches[0].0)).map_err(|_| BAD)?;
        for (name, id) in branches {
            let file = root.join(name);
            fs::create_dir_all(file.parent().ok_or(INVALID)?).map_err(|_| BAD)?;
            fs::write(file, format!("{id}\n")).map_err(|_| BAD)?;
        }
        let pinned = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| BAD)?);
        if let Some(info) = refs::subdir(&pinned, "info").map_err(|_| DENIED)? {
            if refs::ref_file(&info, "attributes", 128 * 1024)
                .map_err(|_| DENIED)?
                .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(LOCAL);
            }
            if let Some(exclude) =
                refs::ref_file(&info, "exclude", 128 * 1024).map_err(|_| DENIED)?
            {
                fs::write(root.join("info/exclude"), exclude).map_err(|_| BAD)?;
            }
        }
        let path = ruca_workspace::diagnostics::search_path().map_err(|_| BAD)?;
        let git = ruca_workspace::canonical_path(
            &ruca_workspace::diagnostics::locate("git", &path).ok_or(LOCAL)?,
        )
        .map_err(|_| LOCAL)?;
        if git.starts_with(&pin.share.project) || git.starts_with(&pin.share.path) {
            return Err(DENIED);
        }
        Ok(Self {
            common,
            git,
            work: StableDir::open(&pin.share.path, pin.share.directory())?,
        })
    }
    pub(in crate::git_inspection) fn path(&self) -> &Path {
        self.common.path()
    }
    pub(in crate::git_inspection) fn command(&self, odb: &Path) -> Command {
        let mut c = Command::new(&self.git);
        let root = self.common.path();
        c.env_clear()
            .current_dir(&self.work.path)
            .env("PATH", self.git.parent().expect("resolved Git program"))
            .env("GIT_COMMITTER_NAME", "ruca")
            .env("GIT_COMMITTER_EMAIL", "ruca@localhost")
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty"))
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_DIR", root)
            .env("GIT_WORK_TREE", ".")
            .env("GIT_OBJECT_DIRECTORY", odb)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_0", root.join("hooks"))
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        if let Some(system) = std::env::var_os("SystemRoot") {
            c.env("SystemRoot", system);
        }
        c
    }
}
