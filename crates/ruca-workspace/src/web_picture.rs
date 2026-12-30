//! One picture, web page header or JSON file from the web, only after the reader asks for it.
//!
//! The request tells nothing about the reader but the address it comes from: no cookie, no
//! sign-in, no referrer. It goes to public addresses only, and what was checked is what is
//! connected to: names are looked up here, once for each connection, and never by a proxy.

use crate::invalid;
use reqwest::{
    StatusCode, Url,
    blocking::Client,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{ACCEPT, CONTENT_TYPE, LOCATION},
    redirect::Policy,
};
use std::{
    error::Error,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};

/// As large as GitHub takes a picture.
const MAX_BYTES: u64 = 10 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy)]
struct Rules {
    scheme: &'static str,
    reachable: fn(IpAddr) -> bool,
    time: Duration,
}

const WEB: Rules = Rules {
    scheme: "https",
    reachable: public,
    time: Duration::from_secs(30),
};

const NOT_PUBLIC: &str = "Its address is not on the public internet.";
const SLOW: &str = "It took too long.";

/// The bytes at an `https` address, which can be anything. Blocks, so call it off the UI thread.
pub fn fetch(address: &str) -> io::Result<Vec<u8>> {
    fetch_by(address, WEB)
}

/// Whether an address belongs to the public internet: not to this computer, its network, or a
/// block with another purpose.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            // Azure gives every machine there its settings at this one.
            if ip == Ipv4Addr::new(168, 63, 129, 16) {
                return false;
            }
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, ..)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => match ip.segments() {
            // These two reach an IPv4 address.
            [0, 0, 0, 0, 0, 0xffff, a, b] | [0x64, 0xff9b, 0, 0, 0, 0, a, b] => {
                public(Ipv4Addr::from((u32::from(a) << 16) | u32::from(b)).into())
            }
            [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
            [first, ..] => (0x2000..0x4000).contains(&first),
        },
    }
}

/// Looks a name up and gives only the addresses that may be reached. The connection takes one
/// of these, so a second answer for the same name changes nothing.
struct Lookup(fn(IpAddr) -> bool);

impl Resolve for Lookup {
    fn resolve(&self, name: Name) -> Resolving {
        let reachable = self.0;
        Box::pin(async move {
            // This blocks the client's own thread, which has nothing else to do.
            let found: Vec<SocketAddr> = (name.as_str(), 0)
                .to_socket_addrs()?
                .filter(|address| reachable(address.ip()))
                .collect();
            if found.is_empty() {
                return Err(NOT_PUBLIC.into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn check(url: &Url, rules: Rules) -> io::Result<()> {
    if url.scheme() != rules.scheme {
        return Err(invalid("Only https addresses are loaded."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("Its address holds a sign-in."));
    }
    let host = url.host_str().unwrap_or_default();
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        // A name is checked when it is looked up.
        Err(_) if !host.is_empty() => Ok(()),
        Ok(ip) if (rules.reachable)(ip) => Ok(()),
        _ => Err(invalid(NOT_PUBLIC)),
    }
}

fn failure(error: reqwest::Error) -> io::Error {
    if error.is_timeout() {
        return io::Error::new(io::ErrorKind::TimedOut, SLOW);
    }
    // The first cause says what happened. The rest names the address again.
    let mut cause: &dyn Error = &error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    match cause.to_string() {
        cause if cause == NOT_PUBLIC => invalid(NOT_PUBLIC),
        cause => io::Error::other(format!("It could not be reached: {cause}")),
    }
}

/// Editor schemas come only from the listed resources. No part of the document,
/// including a path, query or fragment on an address it supplies, goes into the request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schema(&'static str);

impl Schema {
    /// An explicit schema, or one suggested for a file of this name.
    pub fn named(name: &str) -> Option<Self> {
        let name = name
            .strip_prefix("https://www.schemastore.org/")
            .or_else(|| name.strip_prefix("https://json.schemastore.org/"))
            .unwrap_or(name);
        let name = match name {
            "package.json" => "package.json",
            "tsconfig.json" => "tsconfig.json",
            "jsconfig.json" => "jsconfig.json",
            "composer.json" => "composer.json",
            "lerna.json" => "lerna.json",
            "renovate.json" => "renovate.json",
            "prettierrc.json" => "prettierrc.json",
            _ => return None,
        };
        Some(Self(name))
    }

    pub fn address(self) -> String {
        format!("https://www.schemastore.org/{}", self.0)
    }

    /// One explicit download, with no sign-in or redirects.
    pub fn fetch(self) -> io::Result<Vec<u8>> {
        let rules = Rules {
            time: Duration::from_secs(10),
            ..WEB
        };
        request(&self.address(), rules, Kind::Schema)
    }
}

/// A small public JSON document requested by the user. Never follow redirects or use credentials.
pub fn public_json(address: &str) -> io::Result<Vec<u8>> {
    request(
        address,
        Rules {
            time: Duration::from_secs(10),
            ..WEB
        },
        Kind::Json,
    )
}

/// At most the start of the HTML at an ordinary public HTTPS URL, in memory only.
/// Never send cookies or follow a redirect, load linked resources or render the page.
pub fn page_head(address: &str) -> io::Result<Vec<u8>> {
    let url = Url::parse(address).map_err(|_| invalid("Invalid page address."))?;
    if url.port().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("This address cannot be previewed."));
    }
    request(
        address,
        Rules {
            time: Duration::from_secs(6),
            ..WEB
        },
        Kind::Page,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Image,
    Schema,
    Json,
    Page,
}

fn fetch_by(address: &str, rules: Rules) -> io::Result<Vec<u8>> {
    request(address, rules, Kind::Image)
}

fn request(address: &str, rules: Rules, kind: Kind) -> io::Result<Vec<u8>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let until = Instant::now() + rules.time;
    let (accept, limit, too_large) = match kind {
        Kind::Page => ("text/html", 64 * 1024, ""),
        Kind::Json => (
            "application/json",
            2 * 1024 * 1024,
            "The catalog exceeds 2 MiB.",
        ),
        Kind::Schema => (
            "application/schema+json,application/json",
            2 * 1024 * 1024,
            "The schema exceeds 2 MiB.",
        ),
        Kind::Image => (
            "image/png,image/jpeg,image/gif,image/webp",
            MAX_BYTES,
            "It is larger than 10 MB.",
        ),
    };
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .referer(false)
        .retry(reqwest::retry::never())
        .dns_resolver(Arc::new(Lookup(rules.reachable)))
        .user_agent("ruca")
        .build()
        .map_err(io::Error::other)?;
    let slow = || io::Error::new(io::ErrorKind::TimedOut, SLOW);
    let mut url = Url::parse(address).map_err(|_| invalid("Its address is not valid."))?;
    for _ in 0..=MAX_REDIRECTS {
        check(&url, rules)?;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(slow());
        }
        let mut answer = client
            .get(url.clone())
            .header(ACCEPT, accept)
            .timeout(left)
            .send()
            .map_err(failure)?;
        let status = answer.status();
        if status.is_redirection() {
            match kind {
                Kind::Image => {}
                Kind::Schema => return Err(invalid("The schema moved to another address.")),
                _ => return Err(invalid("The address redirects elsewhere.")),
            }
            let next = answer.headers().get(LOCATION);
            let next = next.and_then(|next| next.to_str().ok());
            url = next
                .and_then(|next| url.join(next).ok())
                .ok_or_else(|| invalid("It was moved to an address that is not valid."))?;
            continue;
        }
        if matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "It is gone, or it needs a sign-in, which Ruca does not send.",
            ));
        }
        if status != StatusCode::OK {
            return Err(io::Error::other(format!(
                "The server answered with HTTP {}.",
                status.as_u16()
            )));
        }
        if kind == Kind::Page {
            let media = answer
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or_default()
                .trim();
            if !media.eq_ignore_ascii_case("text/html") {
                return Err(invalid("This is not an HTML page."));
            }
        }
        let large = || invalid(too_large);
        if kind != Kind::Page && answer.content_length().is_some_and(|size| size > limit) {
            return Err(large());
        }
        let mut data = Vec::new();
        let mut part = [0; 64 * 1024];
        loop {
            let read = answer.read(&mut part);
            let read = read.map_err(|e| match e.downcast::<reqwest::Error>() {
                Ok(e) => failure(e),
                Err(e) => e,
            })?;
            if read == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&part[..read]);
            if kind == Kind::Page && data.len() as u64 >= limit {
                data.truncate(limit as usize);
                return Ok(data);
            }
            if data.len() as u64 > limit {
                return Err(large());
            }
            // One that sends a byte now and then would never run into the time of a read.
            if Instant::now() > until {
                return Err(slow());
            }
        }
    }
    Err(invalid("It was moved too many times."))
}

#[cfg(test)]
mod tests;
