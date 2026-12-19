//! Bound GitHub task reads. Reconstruct links from the selected origin and
//! project fields explicitly so raw API objects never leave the runtime.
use super::{Api, MAX_ID, RuntimeBinding, Value, id, invalid, io, json, require_head, text};
use crate::github::{
    lookup::{self, Lookup},
    work_items::{
        self,
        tasks::{Kind, Query},
    },
};

pub enum ItemRead<'a> {
    Upstream,
    Rate,
    List {
        kind: Option<Kind>,
        search: &'a str,
        page: u32,
        limit: u16,
        count: bool,
    },
    Item {
        number: u64,
        kind: Option<Kind>,
        details: bool,
    },
    Comments {
        number: u64,
        page: u32,
        review: bool,
    },
    Branch {
        branch: &'a str,
    },
    File {
        number: u64,
        path: &'a str,
        sha: &'a str,
        offset: usize,
        original: bool,
    },
}

impl RuntimeBinding {
    pub fn work_item_read(&self, read: ItemRead<'_>) -> io::Result<Value> {
        self.with_api(None, |api| api.task(read))
    }
}

fn checked(value: &Value, n: usize) -> io::Result<&str> {
    text(value)
        .filter(|s| s.len() <= n && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Invalid GitHub metadata"))
}

fn body(v: &Value) -> io::Result<&str> {
    match v {
        Value::Null => Ok(""),
        Value::String(s) if s.len() <= 256 * 1024 => Ok(s),
        _ => Err(invalid("Invalid GitHub body")),
    }
}
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Issue => "issue",
        Kind::PullRequest => "pr",
    }
}

impl Api<'_> {
    fn card(&self, row: &Value, number: u64, kind: Kind, details: bool) -> io::Result<Value> {
        let repo = self.slug()?;
        let pull = kind == Kind::PullRequest;
        if id(&row["number"]) != Some(number)
            || !matches!(row["state"].as_str(), Some("open" | "closed"))
        {
            return Err(invalid("Unexpected GitHub item"));
        }
        if let Some(url) = row.get("repository_url") {
            let expected = format!("https://api.github.com/repos/{repo}");
            if url.as_str().is_none_or(|s| {
                !(s.eq_ignore_ascii_case(self.base)
                    || self.web == "https://github.com" && s.eq_ignore_ascii_case(&expected))
            }) || row["pull_request"].is_object() != pull
            {
                return Err(invalid("Unexpected issue repository or type"));
            }
        } else if !pull
            || text(&row["base"]["repo"]["full_name"]).is_none_or(|s| !s.eq_ignore_ascii_case(repo))
        {
            return Err(invalid("Unexpected pull request repository"));
        }
        let page = if pull { "pull" } else { "issues" };
        let mut card = json!({"id":id(&row["id"]).ok_or_else(||invalid("Missing item identity"))?,
            "type":kind_name(kind),"number":number,"title":checked(&row["title"],4096)?,"state":row["state"],
            "author":text(&row["user"]["login"]),"url":format!("{}/{repo}/{page}/{number}",self.web),
            "updatedAt":checked(&row["updated_at"],64)?,"draft":row["draft"].as_bool()});
        if details {
            card["body"] = json!(body(&row["body"])?);
            for (collection, key) in [("labels", "name"), ("assignees", "login")] {
                let mut values = Vec::new();
                if let Some(items) = row[collection].as_array() {
                    if items.len() > 256 {
                        return Err(invalid("Too many GitHub field values"));
                    }
                    for entry in items {
                        values.push(checked(&entry[key], 512)?)
                    }
                }
                card[collection] = json!(values);
            }
        }
        if pull && row.get("head").is_some() {
            for side in ["base", "head"] {
                let sha = checked(&row[side]["sha"], 64)?;
                require_head(sha)?;
                card[side] = json!({"ref":checked(&row[side]["ref"],1024)?,"sha":sha});
            }
        }
        Ok(card)
    }

    fn selected(&self, n: u64, kind: Option<Kind>, details: bool) -> io::Result<Value> {
        if !(1..=MAX_ID).contains(&n) {
            return Err(invalid("Missing item number"));
        }
        let row = self.json(&format!("/issues/{n}"))?;
        let actual = if row["pull_request"].is_object() {
            Kind::PullRequest
        } else {
            Kind::Issue
        };
        if kind.is_some_and(|k| k != actual) {
            return Err(invalid("Different work item type"));
        }
        let mut card = self.card(&row, n, actual, details)?;
        if details && actual == Kind::PullRequest {
            let pr = self.json(&format!("/pulls/{n}"))?;
            let details = self.card(&pr, n, actual, true)?;
            if details["updatedAt"] != card["updatedAt"] || details["title"] != card["title"] {
                return Err(invalid("Pull request changed during lookup"));
            }
            card = details;
        }
        Ok(card)
    }

    fn typed_items(
        &self,
        kind: Kind,
        query: &str,
        page: u32,
        limit: u16,
    ) -> io::Result<(Vec<Value>, u64)> {
        let parsed = Query::parse(kind, query)?;
        let mut filter = String::new();
        let has_state = parsed
            .terms()
            .iter()
            .any(|s| matches!(s.as_str(), "state:all" | "is:closed" | "is:merged"));
        if !has_state {
            filter.push_str(" is:open")
        }
        for term in parsed.terms() {
            if term == "state:all" {
                continue;
            }
            if self.token.is_none() && term.to_ascii_lowercase().ends_with(":@me") {
                return Err(invalid("Sign in for @me filters"));
            }
            filter.push(' ');
            filter.push_str(term);
        }
        let (rows, count) = work_items::search_rows(
            self.base,
            self.slug()?,
            kind_name(kind),
            &filter,
            page,
            limit,
            self.token,
        )?;
        let cards = rows
            .iter()
            .map(|row| {
                let n = id(&row["number"]).ok_or_else(|| invalid("Missing work item number"))?;
                self.card(row, n, kind, false)
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok((cards, count))
    }

    fn task(&self, read: ItemRead<'_>) -> io::Result<Value> {
        let repo = self.slug()?;
        match read {
            ItemRead::List {
                kind,
                search,
                page,
                limit,
                count,
            } => {
                if self.web != "https://github.com"
                    || page == 0
                    || !(1..=100).contains(&limit)
                    || (u64::from(page) - 1) * u64::from(limit) >= 1000
                {
                    return Err(invalid(
                        "Search GitHub.com within the first 1000 items of each type",
                    ));
                }
                let mut result = json!({"repository":repo,"items":[],"counts":{},"nextPages":{},"incomplete":[],"truncated":{}});
                let mut items = Vec::new();
                let mut success = false;
                let mut total = 0u64;
                let mut missing = Vec::new();
                for k in [Kind::Issue, Kind::PullRequest] {
                    if kind.is_some_and(|target| target != k) {
                        continue;
                    }
                    let key = kind_name(k);
                    match self.typed_items(k, search, page, limit) {
                        Ok((cards, n)) => {
                            success = true;
                            result["counts"][key] = json!(n);
                            total = total
                                .checked_add(n)
                                .ok_or_else(|| invalid("Invalid search result count"))?;
                            result["truncated"][key] = json!(n > 1000);
                            result["nextPages"][key] = json!(
                                (!count && u64::from(page) * u64::from(limit) < n.min(1000))
                                    .then_some(page + 1)
                            );
                            if !count {
                                items.extend(cards)
                            }
                        }
                        Err(e) if kind.is_some() => return Err(e),
                        Err(_) => missing.push(key),
                    }
                }
                if !success {
                    return Err(invalid("No verified GitHub search page"));
                }
                items.sort_by(|a, b| {
                    b["updatedAt"]
                        .as_str()
                        .cmp(&a["updatedAt"].as_str())
                        .then_with(|| b["number"].as_u64().cmp(&a["number"].as_u64()))
                });
                result["items"] = json!(items);
                result["counts"]["total"] = json!(missing.is_empty().then_some(total));
                result["incomplete"] = json!(missing);
                Ok(result)
            }
            ItemRead::Item {
                number,
                kind,
                details,
            } => Ok(json!({"item":self.selected(number,kind,details)?})),
            ItemRead::Upstream => {
                let origin = self.json("")?;
                if !checked(&origin["full_name"], 205)?.eq_ignore_ascii_case(repo) {
                    return Err(invalid("GitHub repository changed"));
                }
                if origin["fork"] == false {
                    return Ok(Value::Null);
                }
                let name = checked(&origin["parent"]["full_name"], 205)?;
                let (owner, project) = name
                    .split_once('/')
                    .filter(|_| crate::github::remote_slug(name) == Some(name))
                    .ok_or_else(|| invalid("Missing GitHub parent"))?;
                Ok(
                    json!({"owner":owner,"repo":project,"host":self.web.trim_start_matches("https://")}),
                )
            }
            ItemRead::Rate => {
                let data = lookup::lookup(self.base, self.token, Lookup::Rate)?;
                let mut result = json!({});
                for name in ["core", "search", "graphql"] {
                    let v = &data["resources"][name];
                    if let (Some(limit), Some(remaining), Some(reset)) = (
                        v["limit"].as_u64(),
                        v["remaining"].as_u64(),
                        v["reset"].as_u64(),
                    ) {
                        result[name] = json!({"limit":limit,"remaining":remaining,"reset":reset});
                    }
                }
                if result["core"].is_null() {
                    return Err(invalid("Missing GitHub quota"));
                }
                Ok(result)
            }
            ItemRead::Branch { branch } => {
                let page = lookup::lookup(
                    self.base,
                    self.token,
                    Lookup::Branch {
                        branch,
                        owner: None,
                        page: 1,
                        limit: 30,
                    },
                )?;
                let rows = page["items"]
                    .as_array()
                    .ok_or_else(|| invalid("Missing pull request list"))?;
                let row = rows
                    .iter()
                    .find(|row| row["state"] == "open")
                    .or_else(|| rows.first());
                let pr = row
                    .map(|r| {
                        self.card(
                            r,
                            id(&r["number"])
                                .ok_or_else(|| invalid("Missing pull request number"))?,
                            Kind::PullRequest,
                            false,
                        )
                    })
                    .transpose()?;
                Ok(json!({"pullRequest":pr}))
            }
            ItemRead::Comments {
                number,
                page,
                review,
            } => {
                if page == 0 {
                    return Err(invalid("Choose a positive page"));
                }
                let selected = self.selected(number, review.then_some(Kind::PullRequest), false)?;
                let resource = if review { "pulls" } else { "issues" };
                let link = if review {
                    "pull_request_url"
                } else {
                    "issue_url"
                };
                let expected = format!("{}/{resource}/{number}", self.base);
                let response = self.response(&format!(
                    "/{resource}/{number}/comments?per_page=10&page={page}"
                ))?;
                let (rows, more) = lookup::page_rows(response, 10)?;
                let mut comments = Vec::new();
                for row in rows {
                    if !checked(&row[link], 4096)?.eq_ignore_ascii_case(&expected) {
                        return Err(invalid("GitHub comment belongs to a different item"));
                    }
                    comments.push(json!({"id":id(&row["id"]).ok_or_else(||invalid("Missing comment ID"))?,
                        "body":body(&row["body"])?,"author":text(&row["user"]["login"]),"updatedAt":text(&row["updated_at"]),
                        "path":text(&row["path"]),"line":row["line"].as_u64()}));
                }
                Ok(
                    json!({"item":selected,"comments":comments,"nextPage":if more{page.checked_add(1)}else{None}}),
                )
            }
            ItemRead::File {
                number,
                path,
                sha,
                offset,
                original,
            } => {
                require_head(sha)?;
                if !(1..=MAX_ID).contains(&number) {
                    return Err(invalid("Choose a pull request"));
                }
                let data = lookup::lookup(
                    self.base,
                    self.token,
                    Lookup::File {
                        number,
                        path,
                        commit: Some(sha),
                    },
                )?;
                let key = if original { "original" } else { "modified" };
                let content = data[key].as_str().ok_or_else(|| invalid("File missing"))?;
                if !content.is_char_boundary(offset) {
                    return Err(invalid("Select a valid UTF-8 byte offset"));
                }
                let end = content.floor_char_boundary(offset.saturating_add(128 * 1024));
                Ok(
                    json!({"number":number,"path":path,"oldPath":data["oldPath"],"status":data["status"],"baseSha":data["baseSha"],"headSha":data["headSha"],
                    "side":key,"content":&content[offset..end],"next":end,"more":end<content.len(),
                    "binary":data[format!("{key}IsBinary")],"tooLarge":data[format!("{key}TooLarge")]}),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use std::time::Duration;
    fn read(base: &str, q: ItemRead<'_>) -> io::Result<Value> {
        let base = format!("{base}/repos/owner/project");
        Api::open(&base, Some("fixture-only"), Duration::from_secs(5))?.task(q)
    }
    fn issue() -> Value {
        json!({"repository_url":"https://api.github.com/repos/owner/project","number":7,"id":12,
            "state":"open","title":"app","body":"description","updated_at":"2026-12-01T09:00:00Z",
            "labels":[{"name":"help","secret":"PRIVATE"}],"assignees":[{"login":"qa","email":"PRIVATE"}],
            "user":{"login":"dev","email":"PRIVATE"},"html_url":"https://invalid.example/private"})
    }
    #[test]
    fn issue_and_pull_cards_reject_a_foreign_origin_and_omit_provider_private_fields() {
        let issue = issue();
        let q = || ItemRead::Item {
            number: 7,
            kind: None,
            details: true,
        };
        let (result, wire) = serve(vec![(200, issue.to_string())], |base| read(base, q()));
        let result = result.unwrap();
        assert_eq!(wire[0].target, "/repos/owner/project/issues/7");
        assert_eq!(
            result["item"]["url"],
            "https://github.com/owner/project/issues/7"
        );
        assert_eq!(result["item"]["labels"], json!(["help"]));
        assert!(!result.to_string().contains("PRIVATE"));
        let mut pr = issue;
        pr["pull_request"] = json!({});
        let mut detail = pr.clone();
        detail.as_object_mut().unwrap().remove("repository_url");
        detail["base"] =
            json!({"repo":{"full_name":"other/project"},"ref":"main","sha":"a".repeat(40)});
        detail["head"] = json!({"ref":"feat","sha":"b".repeat(40)});
        let fetch = |v: &Value| {
            serve(vec![(200, pr.to_string()), (200, v.to_string())], |base| {
                read(base, q())
            })
            .0
        };
        assert!(fetch(&detail).is_err());
        detail["base"]["repo"]["full_name"] = json!("owner/project");
        assert_eq!(fetch(&detail).unwrap()["item"]["head"]["ref"], "feat");
        detail["updated_at"] = json!("changed");
        assert!(fetch(&detail).is_err());
    }
    #[test]
    fn partial_search_retains_a_good_page_but_never_turns_failure_into_zero() {
        let (v, requests) = serve(
            vec![
                (
                    200,
                    json!({"incomplete_results":false,"total_count":46,"items":[issue()]})
                        .to_string(),
                ),
                (503, "{}".into()),
            ],
            |base| {
                read(
                    base,
                    ItemRead::List {
                        kind: None,
                        search: "label:help",
                        page: 1,
                        limit: 10,
                        count: false,
                    },
                )
            },
        );
        let result = v.unwrap();
        assert_eq!(result["counts"]["issue"], 46);
        assert!(result["counts"]["total"].is_null());
        assert_eq!(result["nextPages"]["issue"], 2);
        assert_eq!(result["incomplete"], json!(["pr"]));
        assert_eq!(result["items"][0]["number"], 7);
        assert!(result["items"][0].get("body").is_none());
        assert!(requests[0].target.contains("repo%3Aowner%2Fproject"));
        let (v, wire) = serve(vec![], |base| {
            read(
                base,
                ItemRead::List {
                    kind: Some(Kind::Issue),
                    search: "repo:other/name",
                    page: 1,
                    limit: 10,
                    count: false,
                },
            )
        });
        assert!(v.is_err() && wire.is_empty());
    }
    #[test]
    fn branch_and_quota_results_do_not_expose_unselected_metadata() {
        let (v,_)=serve(vec![(200,json!({"resources":{"core":{"limit":50,"remaining":10,"reset":400,"token":"PRIVATE"},"unused":{"token":"PRIVATE"}}}).to_string())],|base|read(base,ItemRead::Rate));
        assert_eq!(
            v.unwrap(),
            json!({"core":{"limit":50,"remaining":10,"reset":400}})
        );
        let (v,_)=serve(vec![(200,json!([{"number":4,"head":{"label":"owner:other","ref":"other"},"base":{"repo":{"full_name":"owner/project"}}}]).to_string())],|base|read(base,ItemRead::Branch{branch:"work"}));
        assert!(v.is_err());
    }
}
