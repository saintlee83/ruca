//! Named references to environment variables. Credential values stay in the calling process.
use crate::{Store, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, io, str::FromStr};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Github,
    Gitlab,
    Linear,
    Jira,
}

impl FromStr for Service {
    type Err = io::Error;
    fn from_str(s: &str) -> io::Result<Self> {
        match s {
            "github" => Ok(Self::Github),
            "gitlab" => Ok(Self::Gitlab),
            "linear" => Ok(Self::Linear),
            "jira" => Ok(Self::Jira),
            _ => Err(invalid("Expected github, gitlab, linear or jira")),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct References {
    pub token_env: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_id_env: Option<String>,
}
impl References {
    fn validate(&self, service: Service) -> io::Result<()> {
        if service == Service::Jira {
            if self.site_env.is_none() || self.email_env.is_none() {
                return Err(invalid(
                    "A Jira account requires --site-env and --email-env",
                ));
            }
        } else if self.site_env.is_some() || self.email_env.is_some() || self.cloud_id_env.is_some()
        {
            return Err(invalid(
                "Site, email and cloud ID references are only valid for Jira",
            ));
        }
        for key in std::iter::once(&self.token_env)
            .chain(self.site_env.iter())
            .chain(self.email_env.iter())
            .chain(self.cloud_id_env.iter())
        {
            if !(1..=128).contains(&key.len())
                || !key.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit())
                })
            {
                return Err(invalid(
                    "Supply environment variable names using letters, digits and underscores",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    pub selected: Option<String>,
    pub names: BTreeMap<String, References>,
}

impl Store {
    pub fn accounts(&self) -> io::Result<BTreeMap<Service, Accounts>> {
        Ok(self.catalog()?.accounts)
    }
    pub fn set_account(&self, service: Service, name: &str, refs: References) -> io::Result<()> {
        if !(1..=64).contains(&name.len())
            || !name.bytes().enumerate().all(|(i, b)| {
                b.is_ascii_alphanumeric() || (i != 0 && matches!(b, b'_' | b'-' | b'.'))
            })
        {
            return Err(invalid(
                "Use an account name of 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit",
            ));
        }
        refs.validate(service)?;
        self.change_catalog(|c| {
            c.accounts
                .entry(service)
                .or_default()
                .names
                .insert(name.to_owned(), refs);
            Ok(())
        })
    }
    pub fn select_account(&self, service: Service, name: Option<&str>) -> io::Result<()> {
        self.change_catalog(|c| {
            let accounts = c.accounts.entry(service).or_default();
            if let Some(name) = name
                && !accounts.names.contains_key(name)
            {
                return Err(invalid("Unknown account for this service"));
            }
            accounts.selected = name.map(str::to_owned);
            Ok(())
        })
    }
    pub fn remove_account(&self, service: Service, name: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            let accounts = c
                .accounts
                .get_mut(&service)
                .ok_or_else(|| invalid("Unknown account for this service"))?;
            if accounts.selected.as_deref() == Some(name) {
                return Err(invalid(
                    "Select another account or --default before removing the active account",
                ));
            }
            accounts
                .names
                .remove(name)
                .ok_or_else(|| invalid("Unknown account for this service"))?;
            if accounts.names.is_empty() {
                c.accounts.remove(&service);
            }
            Ok(())
        })
    }
}

pub(crate) fn selected(service: Service) -> io::Result<Option<References>> {
    let Some(mut accounts) = Store::open_default()?.accounts()?.remove(&service) else {
        return Ok(None);
    };
    let Some(name) = accounts.selected else {
        return Ok(None);
    };
    let refs = accounts
        .names
        .remove(&name)
        .ok_or_else(|| invalid("Selected account no longer exists"))?;
    refs.validate(service)?;
    Ok(Some(refs))
}

pub(crate) fn required(key: &str) -> io::Result<String> {
    let value =
        env::var(key).map_err(|_| invalid(format!("Set {key} for the selected account")))?;
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(invalid(format!("Invalid value for account variable {key}")));
    }
    Ok(value)
}

pub(crate) fn token(service: Service, default_keys: &[&str]) -> io::Result<Option<String>> {
    if let Some(refs) = selected(service)? {
        return required(&refs.token_env).map(Some);
    }
    Ok(default_keys
        .iter()
        .find_map(|key| env::var(key).ok().filter(|v| !v.is_empty())))
}
