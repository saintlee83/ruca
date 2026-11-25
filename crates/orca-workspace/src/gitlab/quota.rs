//! Account-wide GitLab REST quota. Only quota headers enter the paired response or cache.
use super::{GitLab, Value, instance, json};
use crate::{Store, accounts::Service, api, invalid};
use reqwest::{
    Method, Url,
    blocking::Response,
    header::{ACCEPT, HeaderMap, HeaderValue},
};
use std::{
    io,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

pub(super) fn request(instance: &Url, token: Option<&HeaderValue>) -> io::Result<Response> {
    let mut request = api::client()?
        .get(instance.join("api/v4/user").map_err(io::Error::other)?)
        .header(ACCEPT, "application/json");
    if let Some(token) = token {
        request = request.header("PRIVATE-TOKEN", token);
    }
    request.send().map_err(io::Error::other)
}
fn integer(value: &str) -> Option<i64> {
    let value = value.trim_start();
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0)
        .then(|| value[..value.len() - unsigned.len() + digits].parse().ok())
        .flatten()
}
fn bucket(headers: &HeaderMap) -> Value {
    let number = |name: &str| {
        [name.to_owned(), format!("x-{name}")]
            .iter()
            .find_map(|k| integer(headers.get(k)?.to_str().ok()?))
    };
    let limit = number("ratelimit-limit");
    let remaining = number("ratelimit-remaining");
    let reset = number("ratelimit-reset").or_else(|| {
        let stamp = headers
            .get("ratelimit-resettime")
            .or_else(|| headers.get("x-ratelimit-resettime"))?
            .to_str()
            .ok()?;
        stamp
            .parse::<jiff::Timestamp>()
            .map(|s| s.as_second())
            .or_else(|_| jiff::fmt::rfc2822::parse(stamp).map(|z| z.timestamp().as_second()))
            .ok()
    });
    if limit.is_none() && remaining.is_none() && reset.is_none() {
        return Value::Null;
    }
    json!({"limit":limit.unwrap_or(0),"remaining":remaining.unwrap_or(0),"resetAt":reset})
}
fn receipt(response: io::Result<Response>, host: Option<&str>) -> Value {
    match response {
        Ok(r) if r.status().is_success() => {
            json!({"ok":true,"snapshot":{"host":host,"fetchedAt":jiff::Timestamp::now().as_millisecond(),"rest":bucket(r.headers())}})
        }
        Ok(r) => json!({"ok":false,"error":format!("GitLab returned HTTP {}",r.status().as_u16())}),
        Err(_) => {
            json!({"ok":false,"error":"Could not read the selected GitLab account's REST quota."})
        }
    }
}
fn host_hint(host: Option<&str>) -> Option<&str> {
    host.map(str::trim).filter(|s| !s.is_empty())
}
impl GitLab {
    pub fn quota_receipt(&self, host: Option<&str>) -> Value {
        let host = host_hint(host);
        if host.is_some_and(|h| instance::instance_origin(h).ok().as_ref() != Some(&self.instance))
        {
            return json!({"ok":false,"error":"GitLab host must match the selected account."});
        }
        receipt(
            self.request(Method::GET, self.account_url("user"), None),
            host,
        )
    }
    pub fn account_quota_receipt(path: &Path, host: Option<&str>) -> io::Result<Value> {
        let host = host_hint(host);
        let (instance, token) = instance::credentials(path, host)?;
        Ok(receipt(request(&instance, token.as_ref()), host))
    }
}
const TTL: Duration = Duration::from_secs(30);
type Snapshot = Option<(Instant, Value)>;
pub struct Grant {
    name: String,
    registration: uuid::Uuid,
    instance: Url,
    token: HeaderValue,
    cache: Mutex<[Snapshot; 2]>,
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
impl Grant {
    pub fn open(store: &Store, name: &str) -> io::Result<Self> {
        let (registration, instance, token) = store.change_catalog_if(|c| {
            let accounts = c.accounts.get(&Service::Gitlab).ok_or_else(denied)?;
            if accounts.selected.as_deref() != Some(name) {
                return Err(denied());
            }
            let refs = accounts.names.get(name).ok_or_else(denied)?;
            let (origin, token) = instance::credential_values(Some(refs), None)?;
            let fresh = c.gitlab_quota_grant.is_none();
            let registration = *c.gitlab_quota_grant.get_or_insert_with(uuid::Uuid::new_v4);
            Ok(((registration, origin, token.ok_or_else(denied)?), fresh))
        })?;
        Ok(Self {
            name: name.to_owned(),
            registration,
            instance,
            token,
            cache: Mutex::default(),
        })
    }
    fn current(&self, store: &Store) -> io::Result<()> {
        let catalog = store.catalog()?;
        let accounts = catalog.accounts.get(&Service::Gitlab).ok_or_else(denied)?;
        if catalog.gitlab_quota_grant != Some(self.registration)
            || accounts.selected.as_deref() != Some(&self.name)
        {
            return Err(denied());
        }
        let refs = accounts.names.get(&self.name).ok_or_else(denied)?;
        let (origin, token) =
            instance::credential_values(Some(refs), None).map_err(|_| denied())?;
        if origin != self.instance || token.as_ref() != Some(&self.token) {
            return Err(denied());
        }
        Ok(())
    }
    pub fn read(&self, store: &Store, host: Option<&str>, force: bool) -> io::Result<Value> {
        let host = host_hint(host);
        if host.is_some_and(|h| instance::instance_origin(h).ok().as_ref() != Some(&self.instance))
        {
            return Err(denied());
        }
        self.current(store)?;
        let mut cache = self
            .cache
            .try_lock()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        let key = usize::from(host.is_some());
        if !force
            && let Some((at, v)) = &cache[key]
            && at.elapsed() < TTL
        {
            let mut result = v.clone();
            result["snapshot"]["host"] = json!(host);
            self.current(store)?;
            return Ok(result);
        }
        let result = receipt(request(&self.instance, Some(&self.token)), host);
        self.current(store)?;
        if result["ok"] == true {
            cache[key] = Some((Instant::now(), result.clone()));
        } else {
            *cache = Default::default();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_buckets_preserve_gitlab_seconds_and_legacy_prefixed_headers() {
        let mut headers = HeaderMap::new();
        assert_eq!(bucket(&headers), Value::Null);
        headers.insert("ratelimit-limit", "unknown".parse().unwrap());
        headers.insert("x-ratelimit-limit", "120;w=60".parse().unwrap());
        assert_eq!(
            bucket(&headers),
            json!({"limit":120,"remaining":0,"resetAt":null})
        );
        headers.insert("ratelimit-remaining", "12".parse().unwrap());
        headers.insert(
            "x-ratelimit-resettime",
            "Tue, 05 Jan 2021 11:00:00 GMT".parse().unwrap(),
        );
        assert_eq!(
            bucket(&headers),
            json!({"limit":120,"remaining":12,"resetAt":1609844400})
        );
        headers.insert("ratelimit-reset", "1700000000".parse().unwrap());
        assert_eq!(bucket(&headers)["resetAt"], 1_700_000_000);
    }

    #[test]
    fn reset_only_bucket_and_invalid_dates_never_invent_a_remaining_count() {
        let mut headers = HeaderMap::new();
        headers.insert("ratelimit-resettime", "unavailable".parse().unwrap());
        assert_eq!(bucket(&headers), Value::Null);
        headers.insert(
            "ratelimit-resettime",
            "2021-01-05T11:00:00Z".parse().unwrap(),
        );
        assert_eq!(
            bucket(&headers),
            json!({"limit":0,"remaining":0,"resetAt":1609844400})
        );
    }
}
