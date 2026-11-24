//! Read gh's account inventory for the host of an explicitly shared repository.
use super::{Grant, Grants, Root, State};
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use orca_workspace::{Store, canonical_path};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, SystemTime},
};

pub(crate) struct Accounts {
    projects: Grants,
    entries: BTreeMap<PathBuf, Entry>,
}
struct Entry {
    host: String,
    origin: String,
    gh: PathBuf,
    file: Handle,
    size: u64,
    modified: SystemTime,
    capability: Mutex<Option<&'static str>>,
    slot: tokio::sync::Semaphore,
}
fn origin(grant: &Grant, store: &Store) -> Result<String, Fault> {
    let (State::Ready(Some(repo)), Root::Git(pin)) = (grant.active(store)?, &grant.root) else {
        return Err(DENIED);
    };
    crate::git_inspection::source_links::direct_origin(&repo, &pin.admin_dir()?)?.ok_or(DENIED)
}
fn login(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 255
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}
impl Accounts {
    pub fn open(store: &Store, values: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(3) && values.len() <= 48,
            "Choose up to 16 GitHub account inventory projects"
        );
        let paths: Vec<_> = values
            .chunks_exact(3)
            .map(|v| PathBuf::from(&v[0]))
            .collect();
        let projects = Grants::open(store, &paths, credentials)?;
        let mut entries = BTreeMap::new();
        for v in values.chunks_exact(3) {
            let path = canonical_path(Path::new(&v[0]))?;
            let grant = projects
                .0
                .iter()
                .find(|g| g.project.path == path)
                .context("Choose a registered primary checkout")?;
            let host = v[1].trim().to_ascii_lowercase();
            let origin = origin(grant, store)
                .map_err(|_| anyhow::anyhow!("Choose a checkout with one direct GitHub origin"))?;
            orca_workspace::github::binding_repository(&host, &origin)?;
            let supplied = Path::new(&v[2]);
            ensure!(
                supplied.is_absolute(),
                "Choose the absolute path of GitHub CLI"
            );
            let gh = canonical_path(supplied)?;
            ensure!(
                gh.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("gh"))
                    && !gh.starts_with(&path),
                "Choose an installed gh executable outside the checkout"
            );
            #[cfg(windows)]
            ensure!(
                gh.extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe")),
                "Choose gh.exe"
            );
            let file = Handle::from_path(&gh)?;
            let meta = file.as_file().metadata()?;
            ensure!(meta.is_file(), "Choose a regular gh executable");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    meta.mode() & 0o111 != 0 && meta.mode() & 0o6002 == 0,
                    "Choose an executable without set-ID or world-write permissions"
                );
            }
            ensure!(
                entries
                    .insert(
                        path,
                        Entry {
                            host,
                            origin,
                            gh,
                            file,
                            size: meta.len(),
                            modified: meta.modified()?,
                            capability: Mutex::new(None),
                            slot: tokio::sync::Semaphore::new(1)
                        }
                    )
                    .is_none(),
                "Duplicate GitHub account project"
            );
        }
        Ok(Self { projects, entries })
    }
    pub fn query(&self, store: &Store, method: &str, p: &Value) -> Result<Value, Fault> {
        let g = self.projects.select(store, p)?;
        let entry = self.entries.get(&g.project.path).ok_or(DENIED)?;
        let validate = method == "github.validateAccountBinding";
        if p.as_object().is_none_or(|obj| {
            obj.keys().any(|k| {
                !(k == "repo"
                    || if validate {
                        k == "host" || k == "user"
                    } else {
                        k == "refreshCapability" && p[k].is_boolean()
                    })
            })
        }) {
            return Err(INVALID);
        }
        let fail = |s| json!({"ok":false,"error":s});
        let who = if validate {
            let user = p["user"].as_str().ok_or(INVALID)?.trim();
            let host = p["host"].as_str().ok_or(INVALID)?.trim();
            if !login(user) || !orca_workspace::github::valid_account_host(host) {
                return Ok(fail("invalid_binding"));
            }
            if !entry.host.eq_ignore_ascii_case(host) {
                return Ok(fail("gh_bound_account_unavailable"));
            }
            Some(user)
        } else {
            None
        };
        let _slot = entry
            .slot
            .try_acquire()
            .map_err(|_| ("busy", "GitHub account inventory is currently busy"))?;
        let check = || {
            if origin(g, store)? != entry.origin || !entry.current() {
                return Err(DENIED);
            }
            Ok(())
        };
        check()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| DENIED)?;
        let answer: Result<Value, Fault> = runtime.block_on(async {
            let cached = *entry.capability.lock().map_err(|_| DENIED)?;
            let capability = if let Some(c) = cached.filter(|_| p["refreshCapability"] != true) {
                c
            } else {
                let c = match entry.run(&["auth", "token", "--help"], true, false).await {
                    Ok((true, text))
                        if text.split_ascii_whitespace().any(|word| word == "--user") =>
                    {
                        "supported"
                    }
                    Ok((true, text)) if text.contains("auth token") => "unsupported",
                    _ => "unknown",
                };
                *entry.capability.lock().map_err(|_| DENIED)? = (c != "unknown").then_some(c);
                c
            };
            if who.is_some() && capability != "supported" {
                return Ok(fail(if capability == "unknown" {
                    "gh_multi_account_capability_unknown"
                } else {
                    "gh_multi_account_unsupported"
                }));
            }
            check()?;
            let (_, text) = entry
                .run(&["auth", "status", "--hostname", &entry.host], true, true)
                .await
                .map_err(|_| {
                    (
                        "github_unavailable",
                        "Could not read the GitHub account inventory",
                    )
                })?;
            let rows = accounts(&text, &entry.host);
            let Some(user) = who else {
                return Ok(json!({"capability":capability,"accounts":rows}));
            };
            let matches: Vec<_> = rows
                .iter()
                .filter(|a| {
                    a["user"]
                        .as_str()
                        .is_some_and(|u| u.eq_ignore_ascii_case(user))
                })
                .collect();
            let keyring: Vec<_> = matches
                .iter()
                .filter(|a| a["source"] == "keyring")
                .collect();
            let [row] = keyring.as_slice() else {
                return Ok(fail(if keyring.is_empty() && !matches.is_empty() {
                    "gh_bound_account_not_keyring"
                } else {
                    "gh_bound_account_unavailable"
                }));
            };
            let actual = row["user"].as_str().ok_or(INVALID)?;
            check()?;
            let resolved = entry
                .run(
                    &["auth", "token", "--hostname", &entry.host, "--user", actual],
                    false,
                    false,
                )
                .await
                .is_ok_and(|r| r.0);
            Ok(if resolved {
                json!({"ok":true,"binding":{"host":entry.host,"user":actual}})
            } else {
                fail("gh_bound_account_unavailable")
            })
        });
        let answer = answer?;
        check()?;
        Ok(answer)
    }
}
impl Entry {
    fn current(&self) -> bool {
        Handle::from_path(&self.gh).is_ok_and(|f| {
            f == self.file
                && f.as_file()
                    .metadata()
                    .is_ok_and(|m| m.len() == self.size && m.modified().ok() == Some(self.modified))
        })
    }
    async fn run(
        &self,
        args: &[&str],
        capture: bool,
        with_env_tokens: bool,
    ) -> io::Result<(bool, String)> {
        if !self.current() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut cmd = crate::child_tree::command(&self.gh)?;
        cmd.args(args).env_clear().stdin(Stdio::null());
        for k in [
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "WINDIR",
            "LOCALAPPDATA",
            "APPDATA",
            "TMPDIR",
            "TMP",
            "TEMP",
            "GH_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ] {
            if let Some(v) = env::var_os(k) {
                cmd.env(k, v);
            }
        }
        if with_env_tokens {
            for k in [
                "GH_TOKEN",
                "GITHUB_TOKEN",
                "GH_ENTERPRISE_TOKEN",
                "GITHUB_ENTERPRISE_TOKEN",
            ] {
                if let Some(v) = env::var_os(k) {
                    cmd.env(k, v);
                }
            }
        }
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok_or_else(|| io::Error::other("Owner home unavailable"))?;
        cmd.current_dir(home)
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1");
        let (mut stdout, stderr, success) =
            crate::child_tree::capture(cmd, capture, 64 * 1024, Duration::from_secs(12)).await?;
        stdout.push(b'\n');
        stdout.extend(stderr);
        Ok((success, String::from_utf8_lossy(&stdout).into_owned()))
    }
}
fn accounts(text: &str, host: &str) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    let mut current = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some((_, tail)) = line.split_once("Logged in to ") {
            current = None;
            let Some((authority, rest)) = tail.split_once(" account ") else {
                continue;
            };
            let Some((user, label)) = rest.split_once(" (") else {
                continue;
            };
            let Some(label) = label.strip_suffix(')') else {
                continue;
            };
            if !authority.eq_ignore_ascii_case(host) || !login(user) || rows.len() >= 256 {
                continue;
            }
            let env = matches!(
                label,
                "GH_TOKEN" | "GITHUB_TOKEN" | "GH_ENTERPRISE_TOKEN" | "GITHUB_ENTERPRISE_TOKEN"
            );
            if !env && label != "keyring" && !label.ends_with("hosts.yml") {
                continue;
            }
            rows.push(json!({"host":host,"user":user,"active":false,"envToken":matches!(label,"GH_TOKEN"|"GITHUB_TOKEN").then_some(label),"source":if env {"env"}else{"keyring"},"scopes":[]}));
            current = Some(rows.len() - 1);
        } else if line.contains("Failed to log in") {
            current = None;
        } else if let Some(i) = current {
            let line = line.trim_start_matches('-').trim();
            if let Some(v) = line.strip_prefix("Active account: ") {
                rows[i]["active"] = (v == "true").into();
            }
            if let Some(v) = line.strip_prefix("Token scopes: ") {
                let scopes: Vec<_> = v
                    .split(',')
                    .map(|s| s.trim().trim_matches(['\'', '"']))
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 100
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
                    })
                    .take(100)
                    .collect();
                rows[i]["scopes"] = json!(scopes);
            }
        }
    }
    rows
}
