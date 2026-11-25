use crate::{api::https_authority, invalid};
use reqwest::Url;
use std::io;

pub struct Request {
    pub owner: String,
    pub owner_type: Option<String>,
    pub host: String,
    pub number: u32,
    pub(super) view: Option<u32>,
    pub(super) list: bool,
}
fn host(input: Option<&str>) -> io::Result<String> {
    let u = https_authority(input.unwrap_or("github.com"))?;
    Ok(u.authority().to_owned())
}
fn owner(s: &str) -> bool {
    s.len() <= 100
        && s.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn positive(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|n| (1..=i32::MAX as u32).contains(n))
}
impl Request {
    pub fn list(
        owner_name: &str,
        owner_type: &str,
        number: u32,
        instance: Option<&str>,
    ) -> io::Result<Self> {
        if !matches!(owner_type, "organization" | "user") {
            return Err(invalid("invalid_owner_type"));
        }
        if !owner(owner_name) || !(1..=i32::MAX as u32).contains(&number) {
            return Err(invalid("Invalid project owner or number"));
        }
        Ok(Self {
            owner: owner_name.into(),
            owner_type: Some(owner_type.into()),
            number,
            host: host(instance)?,
            view: None,
            list: true,
        })
    }
    pub fn resolve(input: &str, instance: Option<&str>) -> io::Result<Self> {
        let input = input.trim();
        if input.is_empty() {
            return Err(invalid("input_required"));
        }
        if input.len() > 2048 {
            return Err(invalid("input_too_large"));
        }
        let bad = || invalid("input_unparseable");
        let ambient = host(instance)?;
        if let Ok(url) = Url::parse(input) {
            if !matches!(url.scheme(), "https" | "http")
                || !url.username().is_empty()
                || url.password().is_some()
                || input.contains('\\')
                || input.chars().any(char::is_control)
            {
                return Err(bad());
            }
            let origin = url.authority().to_owned();
            if origin != "github.com" && origin != ambient {
                return Err(bad());
            }
            let parts = url
                .path()
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let (prefix, login, num, view) = match parts[..] {
                [prefix, login, "projects", num] => (prefix, login, num, None),
                [prefix, login, "projects", num, "views", v] => {
                    (prefix, login, num, Some(positive(v).ok_or_else(bad)?))
                }
                _ => return Err(bad()),
            };
            let kind = match prefix {
                "orgs" => "organization",
                "users" => "user",
                _ => return Err(bad()),
            };
            let mut req = Self::list(login, kind, positive(num).ok_or_else(bad)?, Some(&origin))
                .map_err(|_| bad())?;
            req.list = false;
            req.view = view;
            return Ok(req);
        }
        let (login, num) = input.split_once('/').ok_or_else(bad)?;
        if !owner(login) {
            return Err(bad());
        }
        Ok(Self {
            owner: login.into(),
            owner_type: None,
            host: ambient,
            number: positive(num).ok_or_else(bad)?,
            view: None,
            list: false,
        })
    }
    pub fn matches(&self, approved: &Self) -> bool {
        self.number == approved.number
            && self.owner.eq_ignore_ascii_case(&approved.owner)
            && self.host == approved.host
            && self
                .owner_type
                .as_ref()
                .is_none_or(|t| Some(t) == approved.owner_type.as_ref())
    }
}
