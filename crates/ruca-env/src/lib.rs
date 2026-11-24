//! Runtime settings shared by independently deployed ruca executables.
use std::{env, ffi::OsString};

fn lookup(name: &str, read: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    read(name).or_else(|| read(&format!("ORCA_{}", name.strip_prefix("RUCA_")?)))
}

pub fn var_os(name: &str) -> Option<OsString> {
    lookup(name, |key| env::var_os(key))
}

pub fn var(name: &str) -> Result<String, env::VarError> {
    var_os(name)
        .ok_or(env::VarError::NotPresent)?
        .into_string()
        .map_err(env::VarError::NotUnicode)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_values_win_even_if_empty_and_unbranded_keys_have_no_alias() {
        let env = |name: &str| match name {
            "RUCA_EMPTY" => Some(OsString::new()),
            "ORCA_EMPTY" | "ORCA_OLD" | "ORCA_PORT" => Some("legacy".into()),
            _ => None,
        };
        assert_eq!(lookup("RUCA_EMPTY", env), Some(OsString::new()));
        assert_eq!(lookup("RUCA_OLD", env), Some("legacy".into()));
        assert_eq!(lookup("PORT", env), None);
        assert_eq!(lookup("RUCA_MISSING", env), None);
    }
}
