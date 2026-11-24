//! Merge issue and MR pages from the same verified GitLab project. Counts and cursors remain per type.
use super::{GitLab, Method, Page, Resource, Value, invalid, io, json};
use std::collections::HashSet;
impl GitLab {
    pub(super) fn project_id(&self) -> io::Result<u64> {
        let v = self.object(Method::GET, &[], None)?;
        let id = v["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(|| invalid("Missing GitLab project ID"))?;
        if v["path_with_namespace"]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(&self.project))
        {
            return Err(invalid("GitLab returned another project"));
        }
        Ok(id)
    }
    pub fn work_item(&self, selector: &str) -> io::Result<Value> {
        let kind = match selector.as_bytes().first() {
            Some(b'#') => Resource::Issue,
            Some(b'!') => Resource::MergeRequest,
            _ => {
                return Err(invalid(
                    "Prefix GitLab work item IIDs with # for issues or ! for merge requests",
                ));
            }
        };
        self.iid(kind, selector)?;
        let project = self.project_id()?;
        let item = self.show(kind, selector)?;
        if item["project_id"] != project {
            return Err(invalid(
                "GitLab returned an item outside the selected project",
            ));
        }
        Ok(
            json!({"project":self.project,"projectId":project,"kind":if kind==Resource::Issue{"issue"}else{"mr"},"item":item}),
        )
    }
    pub fn work_items(
        &self,
        state: &str,
        search: Option<&str>,
        page: Page,
        counts: bool,
    ) -> io::Result<Value> {
        if !matches!(state, "all" | "opened" | "closed" | "merged")
            || page.page == 0
            || !(1..=100).contains(&page.limit)
        {
            return Err(invalid("Invalid GitLab work item state or page"));
        }
        let search = search.map(str::trim).filter(|s| !s.is_empty());
        if search.is_some_and(|s| s.len() > 1024 || s.chars().any(char::is_control)) {
            return Err(invalid("Invalid GitLab work item search text"));
        }
        let reference = match search {
            Some(q)
                if q.starts_with(['#', '!'])
                    && q.len() > 1
                    && q[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                let resource = if q.starts_with('#') {
                    Resource::Issue
                } else {
                    Resource::MergeRequest
                };
                Some((resource, self.iid(resource, q)?))
            }
            _ => None,
        };
        let page = if counts {
            Page { page: 1, limit: 1 }
        } else {
            page
        };
        let project = self.project_id()?;
        let mut result = json!({"project":self.project,"projectId":project,"pagePerType":page.page,"limitPerType":page.limit,"counts":{},"nextPages":{},"errors":{},"complete":true});
        let mut items = Vec::new();
        let mut errors = Vec::new();
        let mut successful_sources = 0;
        // GitLab paginates the two resources independently. A merged-state query has no issue source.
        for (type_name, kind) in [("issue", Resource::Issue), ("mr", Resource::MergeRequest)] {
            if kind == Resource::Issue && state == "merged"
                || reference.is_some_and(|(r, _)| r != kind)
            {
                result["counts"][type_name] = 0.into();
                result["nextPages"][type_name] = Value::Null;
                continue;
            }
            let fetch = || -> io::Result<(Vec<Value>, Value, Value)> {
                let mut url = self.url(&[kind.segment()]);
                {
                    let mut pairs = url.query_pairs_mut();
                    pairs
                        .append_pair("scope", "all")
                        .append_pair("order_by", "updated_at")
                        .append_pair("sort", "desc");
                    if state != "all" {
                        pairs.append_pair("state", state);
                    }
                    if let Some((_, iid)) = reference {
                        pairs.append_pair("iids[]", &iid.to_string());
                    } else if let Some(q) = search {
                        pairs.append_pair("search", q);
                    }
                }
                let page_result = self.page(url, page)?;
                let rows = page_result["items"]
                    .as_array()
                    .ok_or_else(|| invalid("Missing GitLab work item collection"))?;
                let mut seen = HashSet::new();
                let mut typed = Vec::new();
                for row in rows {
                    let iid = row["iid"]
                        .as_u64()
                        .filter(|&i| i > 0)
                        .ok_or_else(|| invalid("Missing GitLab work item IID"))?;
                    if row["project_id"] != project
                        || !row["updated_at"].is_string()
                        || reference.is_some_and(|(_, n)| n != iid)
                        || !seen.insert(iid)
                    {
                        return Err(invalid("GitLab returned a foreign or duplicate work item"));
                    }
                    typed.push(json!({"kind":type_name,"iid":iid,"id":row["id"],"title":row["title"],"state":row["state"],"url":row["web_url"],"updatedAt":row["updated_at"]}));
                }
                if rows.len() > page.limit as usize {
                    return Err(invalid("Unexpected GitLab page size"));
                }
                let next = page_result["nextPage"].clone();
                let count = page_result["totalCount"]
                    .as_u64()
                    .or_else(|| (page.page == 1 && next.is_null()).then_some(typed.len() as u64));
                Ok((typed, count.into(), next))
            };
            match fetch() {
                Ok((rows, count, next)) => {
                    successful_sources += 1;
                    items.extend(rows);
                    result["counts"][type_name] = count;
                    result["nextPages"][type_name] = next;
                }
                Err(e) => {
                    let msg = e.to_string();
                    result["complete"] = false.into();
                    result["errors"][type_name] = msg.clone().into();
                    result["counts"][type_name] = Value::Null;
                    errors.push(format!("{type_name}: {msg}"));
                }
            }
        }
        if !errors.is_empty() && successful_sources == 0 {
            return Err(io::Error::other(errors.join("; ")));
        }
        result["counts"]["total"] = result["counts"]["mr"]
            .as_u64()
            .zip(result["counts"]["issue"].as_u64())
            .and_then(|(a, b)| a.checked_add(b))
            .into();
        result["countsComplete"] = result["counts"]["total"].is_u64().into();
        if !counts {
            items.sort_by(|a, b| {
                b["updatedAt"]
                    .as_str()
                    .cmp(&a["updatedAt"].as_str())
                    .then_with(|| a["kind"].as_str().cmp(&b["kind"].as_str()))
                    .then_with(|| b["iid"].as_u64().cmp(&a["iid"].as_u64()))
            });
            result["items"] = items.into();
        }
        Ok(result)
    }
}
