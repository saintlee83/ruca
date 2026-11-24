use crate::{Catalog, Store, canonical_path, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub pairing_file: PathBuf,
    pub host_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.chars().count() > 80
        || name.chars().any(char::is_control)
    {
        return Err(invalid(
            "Expected an environment name of 1 to 80 characters",
        ));
    }
    Ok(())
}

fn ssh_add_prefix(env: &Environment, credential_hash: &[u8]) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    if env.ssh.is_none() || credential_hash.len() != 32 {
        return Err(invalid("Choose an SSH destination and a runtime pairing"));
    }
    let fingerprint = Sha256::digest(serde_json::to_vec(&(env, credential_hash))?);
    Ok(format!("add-{fingerprint:x}-"))
}
impl Catalog {
    fn forget_environment(&mut self, name: &str) -> io::Result<()> {
        let env = self
            .environments
            .remove(name)
            .ok_or_else(|| invalid("Unknown environment"))?;
        self.ssh_grant_ids.remove(name);
        if env.ssh.is_some() {
            self.removed_ssh_targets.retain(|s| s != name);
            self.removed_ssh_targets.push(name.to_owned());
            if self.removed_ssh_targets.len() > 50 {
                let expired = self.removed_ssh_targets.remove(0);
                self.ssh_labels.remove(&expired);
            }
        }
        Ok(())
    }
}

impl Store {
    /// Pin one saved SSH registration at the owner's request. Editing or removing it invalidates the grant.
    pub fn pin_ssh_environment(&self, name: &str) -> io::Result<(String, Environment)> {
        self.change_catalog(|catalog| {
            let env = catalog
                .environments
                .get(name)
                .filter(|env| env.ssh.is_some())
                .ok_or_else(|| invalid("Choose a registered SSH environment"))?
                .clone();
            let id = catalog
                .ssh_grant_ids
                .entry(name.to_owned())
                .or_insert_with(|| uuid::Uuid::new_v4().to_string());
            Ok((id.clone(), env))
        })
    }

    pub fn pinned_ssh_environments(&self) -> io::Result<BTreeMap<String, (String, Environment)>> {
        let mut catalog = self.catalog()?;
        Ok(catalog
            .ssh_grant_ids
            .into_iter()
            .filter_map(|(name, id)| {
                let env = catalog.environments.remove(&name)?;
                Some((name, (id, env)))
            })
            .collect())
    }

    pub fn removed_ssh_labels(&self) -> io::Result<BTreeMap<String, String>> {
        let mut c = self.catalog()?;
        Ok(c.removed_ssh_targets
            .into_iter()
            .map(|name| {
                let label = c.ssh_labels.remove(&name).unwrap_or_else(|| name.clone());
                (name, label)
            })
            .collect())
    }
    pub fn ssh_targets(&self) -> io::Result<BTreeMap<String, (String, String)>> {
        let mut c = self.catalog()?;
        Ok(c.environments
            .into_iter()
            .filter_map(|(name, env)| {
                let address = env.ssh?;
                let label = c.ssh_labels.remove(&name).unwrap_or_else(|| name.clone());
                Some((name, (label, address)))
            })
            .collect())
    }
    pub fn set_ssh_label(
        &self,
        name: &str,
        label: &str,
        expected: &(String, Environment),
    ) -> io::Result<()> {
        if label.trim().is_empty()
            || label != label.trim()
            || label.encode_utf16().count() > 200
            || label.chars().any(char::is_control)
        {
            return Err(invalid(
                "Choose a trimmed SSH display label of up to 200 characters",
            ));
        }
        self.change_catalog(|c| {
            if c.ssh_grant_ids.get(name) != Some(&expected.0)
                || c.environments.get(name) != Some(&expected.1)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SSH registration changed",
                ));
            }
            if label == name {
                c.ssh_labels.remove(name);
            } else {
                c.ssh_labels.insert(name.to_owned(), label.to_owned());
            }
            Ok(())
        })
    }
    pub fn environments(&self) -> io::Result<BTreeMap<String, Environment>> {
        Ok(self.catalog()?.environments)
    }
    /// Reserve the owner's exact new registration. An existing ordinary registration is never adopted.
    pub fn reserve_ssh_adds(
        &self,
        requested: &[(String, Environment, Vec<u8>)],
    ) -> io::Result<Vec<String>> {
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        if requested.len() > 8
            || requested
                .iter()
                .enumerate()
                .any(|(i, (name, _, _))| requested[..i].iter().any(|(prior, _, _)| prior == name))
        {
            return Err(invalid("Choose up to eight distinct SSH registration IDs"));
        }
        self.change_catalog(|c| {
            let mut reserved = Vec::with_capacity(requested.len());
            for (name, env, credential_hash) in requested {
                validate_name(name)?;
                let prefix = ssh_add_prefix(env, credential_hash)?;
                let saved = c
                    .ssh_grant_ids
                    .get(name)
                    .filter(|id| id.starts_with(&prefix));
                if let Some(current) = c.environments.get(name)
                    && (current != env || saved.is_none())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "The selected environment already exists",
                    ));
                }
                let revision = match saved {
                    Some(id) => id.clone(),
                    None => {
                        let id = format!("{prefix}{}", uuid::Uuid::new_v4());
                        c.ssh_grant_ids.insert(name.clone(), id.clone());
                        id
                    }
                };
                reserved.push(revision);
            }
            Ok(reserved)
        })
    }
    /// Atomically claim a still-valid vacant ID, or acknowledge a retry of our own completed registration.
    pub fn add_reserved_ssh(
        &self,
        name: &str,
        env: &Environment,
        credential_hash: &[u8],
        registration: &str,
    ) -> io::Result<()> {
        let approved = ssh_add_prefix(env, credential_hash)?;
        self.change_catalog(|c| {
            if !registration.starts_with(&approved)
                || c.ssh_grant_ids
                    .get(name)
                    .is_none_or(|id| id != registration)
                || c.environments.get(name).is_some_and(|saved| saved != env)
                || c.environments.contains_key(name)
                    && c.ssh_labels.get(name).is_some_and(|label| label != name)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SSH registration changed",
                ));
            }
            if !c.environments.contains_key(name) {
                c.ssh_labels.remove(name);
                c.removed_ssh_targets.retain(|s| s != name);
                c.environments.insert(name.into(), env.clone());
            }
            Ok(())
        })
    }
    pub fn add_environment(&self, name: &str, env: Environment) -> io::Result<()> {
        self.store_environment(None, name, env)
    }
    pub fn edit_environment(
        &self,
        old_name: &str,
        expected: &Environment,
        name: &str,
        env: Environment,
    ) -> io::Result<()> {
        self.store_environment(Some((old_name, expected)), name, env)
    }
    fn store_environment(
        &self,
        old: Option<(&str, &Environment)>,
        name: &str,
        mut env: Environment,
    ) -> io::Result<()> {
        validate_name(name)?;
        env.pairing_file = canonical_path(&env.pairing_file)?;
        if !fs::metadata(&env.pairing_file)?.is_file() {
            return Err(invalid("Expected a regular pairing file"));
        }
        self.change_catalog(|c| {
            if let Some((key, expected)) = old {
                let current = c.environments.get(key).ok_or_else(|| invalid("Unknown environment"))?;
                if current != expected {
                    return Err(invalid("Environment changed during edit; read it again"));
                }
                if current.host_key != env.host_key {
                    return Err(invalid("The pairing file identifies a different host. Add it as a new environment."));
                }
            }
            if Some(name) != old.map(|(key, _)| key) && c.environments.contains_key(name) {
                return Err(invalid("An environment with this name already exists"));
            }
            let prior_label = old.and_then(|(key, previous)| previous.ssh.as_ref().and_then(|_| c.ssh_labels.get(key).cloned()));
            if let Some((key, _)) = old && (key != name || env.ssh.is_none()) {
                c.forget_environment(key)?;
            }
            if env.ssh.is_some() {
                c.removed_ssh_targets.retain(|s| s != name);
                match prior_label {
                    Some(label) => { c.ssh_labels.insert(name.to_owned(), label); }
                    None => { c.ssh_labels.remove(name); }
                }
            }
            if c.environments.get(name) != Some(&env) { c.ssh_grant_ids.remove(name); }
            c.environments.insert(name.to_owned(), env);
            Ok(())
        })
    }
    /// Remove only this approved registration, even if another client reuses the name.
    pub fn remove_pinned_ssh_environment(
        &self,
        name: &str,
        expected: &(String, Environment),
    ) -> io::Result<bool> {
        self.change_catalog(|c| {
            if !c.environments.contains_key(name) {
                return Ok(true);
            }
            if c.ssh_grant_ids.get(name) != Some(&expected.0)
                || c.environments.get(name) != Some(&expected.1)
            {
                return Ok(false);
            }
            c.forget_environment(name)?;
            Ok(true)
        })
    }

    pub fn remove_environment(&self, name: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            if !c.environments.contains_key(name)
                && c.ssh_grant_ids
                    .get(name)
                    .is_some_and(|id| id.starts_with("add-"))
            {
                c.ssh_grant_ids.remove(name);
                return Ok(());
            }
            c.forget_environment(name)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vacant_ssh_reservations_are_revocable_and_batches_are_atomic() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().join("profile"));
        let file = tmp.path().join("link");
        fs::write(&file, "fixture")?;
        let env = Environment {
            pairing_file: canonical_path(&file)?,
            host_key: "fixed".into(),
            ssh: Some("destination".into()),
        };
        let request = |name: &str, hash: u8| (name.to_owned(), env.clone(), vec![hash; 32]);
        let token = store.reserve_ssh_adds(&[request("new", 1)])?.remove(0);
        store.add_environment("occupied", env.clone())?;
        assert!(
            store
                .reserve_ssh_adds(&[request("new", 2), request("occupied", 2)])
                .is_err()
        );
        assert_eq!(
            store.reserve_ssh_adds(&[request("new", 1)])?,
            vec![token.clone()]
        );
        let mut wrong = env.clone();
        wrong.ssh = Some("unapproved".into());
        assert!(
            store
                .add_reserved_ssh("new", &wrong, &[1; 32], &token)
                .is_err()
        );
        assert!(
            store
                .add_reserved_ssh("new", &env, &[2; 32], &token)
                .is_err()
        );
        assert!(!store.environments()?.contains_key("new"));
        store.remove_environment("new")?;
        let next = store.reserve_ssh_adds(&[request("new", 1)])?.remove(0);
        assert_ne!(next, token);
        assert!(
            store
                .add_reserved_ssh("new", &env, &[1; 32], &token)
                .is_err()
        );
        store.add_environment("new", env.clone())?;
        store.remove_environment("new")?;
        assert!(
            store
                .add_reserved_ssh("new", &env, &[1; 32], &next)
                .is_err()
        );
        assert!(!store.environments()?.contains_key("new"));
        Ok(())
    }
    #[test]
    fn removal_history_is_bounded_and_an_in_place_ssh_edit_preserves_all_labels() -> io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().join("profile"));
        let link = tmp.path().join("pairing");
        fs::write(&link, "")?;
        let env = Environment {
            pairing_file: canonical_path(&link)?,
            host_key: "fixture".into(),
            ssh: Some("qa".into()),
        };
        for i in 0..51 {
            let name = format!("lab {i}");
            store.add_environment(&name, env.clone())?;
            store.remove_environment(&name)?;
        }
        let labels = store.removed_ssh_labels()?;
        assert_eq!(labels.len(), 50);
        assert!(!labels.contains_key("lab 0"));
        store.add_environment("Active", env.clone())?;
        store.edit_environment("Active", &env, "Active", env.clone())?;
        assert_eq!(labels, store.removed_ssh_labels()?);
        store.add_environment("lab 1", env)?;
        assert!(!store.removed_ssh_labels()?.contains_key("lab 1"));
        Ok(())
    }
}
