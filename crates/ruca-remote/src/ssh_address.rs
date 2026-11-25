use serde_json::Value;

fn plain_alias(alias: &str) -> bool {
    (1..=255).contains(&alias.len())
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

pub(crate) fn destination(input: &str) -> Option<(String, Option<u16>)> {
    if plain_alias(input) {
        return Some((input.to_owned(), None));
    }
    let authority = input.strip_prefix("ssh://")?;
    let raw = authority.strip_suffix('/').unwrap_or(authority);
    if raw.is_empty()
        || raw.len() > 512
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b"/%?#".contains(&b))
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let u = url::Url::parse(input).ok()?;
    if u.password().is_some() || u.port() == Some(0) {
        return None;
    }
    let host = match u.host()? {
        url::Host::Domain(s) if plain_alias(s) && !s.contains('@') => s.to_owned(),
        url::Host::Ipv4(n) => n.to_string(),
        url::Host::Ipv6(n) => n.to_string(),
        _ => return None,
    };
    let user = u.username();
    if !user.is_empty() && (!plain_alias(user) || user.contains('@')) {
        return None;
    }
    Some((
        if user.is_empty() {
            host
        } else {
            format!("{user}@{host}")
        },
        u.port(),
    ))
}

/// Address saved for a registered target, before OpenSSH applies config aliases.
pub fn registered_address(input: &str) -> Option<(String, Option<u16>, String)> {
    let (destination, port) = destination(input)?;
    let (user, host) = destination.rsplit_once('@').unwrap_or(("", &destination));
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port, user.to_owned()))
}

pub fn editable_fields(address: &str, label: &str) -> Option<Value> {
    let (host, port, username) = registered_address(address)?;
    let mut value = serde_json::json!({"label":label,"host":host,"port":port.unwrap_or(22),
        "username":username,"allowRemoteCliControl":false});
    if !address.starts_with("ssh://") {
        value["configHost"] = host.into();
    }
    Some(value)
}
