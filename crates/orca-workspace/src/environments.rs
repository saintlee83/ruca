use crate::{Store, canonical_path, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Environment {
    pub pairing_file: PathBuf,
    pub host_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}

impl Store {
    pub fn environments(&self) -> io::Result<BTreeMap<String, Environment>> {
        Ok(self.catalog()?.environments)
    }
    pub fn add_environment(&self, name: &str, mut env: Environment) -> io::Result<()> {
        if name.trim().is_empty()
            || name.trim() != name
            || name.chars().count() > 80
            || name.chars().any(char::is_control)
        {
            return Err(invalid(
                "Expected an environment name of 1 to 80 characters",
            ));
        }
        env.pairing_file = canonical_path(&env.pairing_file)?;
        if !fs::metadata(&env.pairing_file)?.is_file() {
            return Err(invalid("Expected a regular pairing file"));
        }
        self.change_catalog(|c| {
            if c.environments.contains_key(name) {
                return Err(invalid("An environment with this name already exists"));
            }
            c.environments.insert(name.to_owned(), env);
            Ok(())
        })
    }
    pub fn remove_environment(&self, name: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            c.environments
                .remove(name)
                .ok_or_else(|| invalid("Unknown environment"))?;
            Ok(())
        })
    }
}
