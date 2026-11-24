use crate::{Store, canonical_path, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
            if let Some((old,expected))=old {
                let current=c.environments.get(old).ok_or_else(||invalid("Unknown environment"))?;
                if current != expected {return Err(invalid("Environment changed during edit; read it again"));}
                if current.host_key!=env.host_key {return Err(invalid("The pairing file identifies a different host. Add it as a new environment."));}
            }
            if Some(name)!=old.map(|(key,_)|key) && c.environments.contains_key(name) {
                return Err(invalid("An environment with this name already exists"));
            }
            if let Some((key,_))=old { c.environments.remove(key); }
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
