use super::invalid;
use rquickjs::{
    Ctx, Error, Runtime,
    loader::{BuiltinLoader, ImportAttributes, Resolver},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    io,
};

pub(super) type Sources = BTreeMap<String, String>;

/// The same POSIX names and lookup order apply on every host. Resolution uses only
/// snapshot keys, including for import() invoked after activation.
struct PackageResolver(HashSet<String>);

fn valid_component(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && !part.eq_ignore_ascii_case("node_modules")
        && !part.contains(['\\', ':', '%', '#', '?'])
        && !part.chars().any(char::is_control)
}

pub(super) fn entry<'a>(main: &'a str, sources: &Sources) -> io::Result<&'a str> {
    let main = main.strip_prefix("./").unwrap_or(main);
    if main.split('/').all(valid_component) && sources.contains_key(main) {
        Ok(main)
    } else {
        Err(invalid(
            "Worker main must name a package-local .js or .mjs module",
        ))
    }
}

impl PackageResolver {
    fn lookup(&self, base: &str, name: &str) -> Option<String> {
        if !self.0.contains(base)
            || name.len() > 1024
            || !(name.starts_with("./") || name.starts_with("../"))
        {
            return None;
        }
        let mut parts: Vec<_> = base.split('/').collect();
        parts.pop();
        let specifier = name.strip_suffix('/').unwrap_or(name);
        for part in specifier.split('/') {
            match part {
                "." => {}
                ".." => {
                    parts.pop()?;
                }
                part if valid_component(part) => parts.push(part),
                _ => return None,
            }
        }
        let target = parts.join("/");
        if !target.is_empty() && !matches!(name.rsplit('/').next(), Some("" | "." | "..")) {
            if self.0.contains(&target) {
                return Some(target);
            }
            if !parts.last()?.contains('.') {
                for ext in [".js", ".mjs"] {
                    let candidate = format!("{target}{ext}");
                    if self.0.contains(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
        for index in ["index.js", "index.mjs"] {
            let path = if target.is_empty() {
                index.to_owned()
            } else {
                format!("{target}/{index}")
            };
            if self.0.contains(&path) {
                return Some(path);
            }
        }
        None
    }
}

impl Resolver for PackageResolver {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if attributes.is_some() {
            return Err(Error::new_resolving_message(
                base,
                name,
                "Worker import attributes are unsupported",
            ));
        }
        self.lookup(base, name).ok_or_else(|| {
            Error::new_resolving_message(
                base,
                name,
                "Expected a relative import of a snapshotted worker module",
            )
        })
    }
}

pub(super) fn configure(runtime: &Runtime, sources: &Sources) {
    let mut loader = BuiltinLoader::default();
    for (path, source) in sources {
        loader.add_module(path.as_str(), source.as_str());
    }
    runtime.set_loader(PackageResolver(sources.keys().cloned().collect()), loader);
}

pub(super) fn snapshot_id(manifest: &str, sources: &Sources) -> String {
    let mut hash = Sha256::new();
    hash.update(b"orca-worker-esm-v1\0");
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    field(manifest.as_bytes());
    for (path, source) in sources {
        field(path.as_bytes());
        field(source.as_bytes());
    }
    format!("sha256:{:x}", hash.finalize())
}
