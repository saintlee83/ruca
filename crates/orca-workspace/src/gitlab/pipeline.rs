//! MR-selected pipeline and job metadata. Project IDs come only from the pinned MR.
use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Pipeline {
    id: u64,
    project_id: u64,
    sha: String,
    #[serde(rename = "ref")]
    branch: String,
}
#[derive(PartialEq)]
struct Pin {
    mr: u64,
    target: u64,
    source: Option<u64>,
    head: String,
    pipeline: Option<Pipeline>,
}
fn number(v: &Value, k: &str) -> io::Result<u64> {
    v[k].as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid(format!("Missing positive GitLab {k}")))
}
fn string<'a>(v: &'a Value, k: &str) -> io::Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("Missing GitLab {k}")))
}
fn selected_pipeline(mr: &Value) -> io::Result<&Value> {
    mr.get("head_pipeline")
        .filter(|v| !v.is_null())
        .or_else(|| mr.get("pipeline"))
        .or_else(|| mr.get("head_pipeline"))
        .ok_or_else(|| invalid("GitLab did not include the MR pipeline field"))
}

impl Pipeline {
    fn revision_kind(&self, iid: u64, target: u64) -> io::Result<&'static str> {
        match self.branch.strip_prefix("refs/merge-requests/") {
            None => Ok("source"),
            Some(s) if s == format!("{iid}/head") => Ok("source"),
            Some(s) if self.project_id == target && s == format!("{iid}/merge") => {
                Ok("merged_result")
            }
            Some(s) if self.project_id == target && s == format!("{iid}/train") => {
                Ok("merge_train")
            }
            _ => Err(invalid(
                "Pipeline ref belongs to a different merge request or project",
            )),
        }
    }
}

fn pin(mr: &Value, instance: &Url, project: &str, iid: u64) -> io::Result<Pin> {
    let target = number(mr, "target_project_id")?;
    let source = if mr["source_project_id"].is_null() {
        None
    } else {
        Some(number(mr, "source_project_id")?)
    };
    if number(mr, "project_id")? != target
        || number(mr, "iid")? != iid
        || !string(mr, "web_url")?
            .eq_ignore_ascii_case(&format!("{instance}{project}/-/merge_requests/{iid}"))
    {
        return Err(invalid(
            "GitLab returned a different target project or merge request",
        ));
    }
    let head = string(mr, "sha")?.to_ascii_lowercase();
    sha(&head)?;
    if mr["diff_refs"]["head_sha"]
        .as_str()
        .is_some_and(|s| !head.eq_ignore_ascii_case(s))
    {
        return Err(invalid("GitLab MR and diff heads disagree"));
    }
    let raw = selected_pipeline(mr)?;
    let pipeline: Option<Pipeline> = serde_json::from_value(raw.clone())?;
    if let Some(p) = &pipeline {
        sha(&p.sha)?;
        if p.id == 0 || (p.project_id != target && Some(p.project_id) != source) {
            return Err(invalid(
                "Pipeline is outside the MR source and target projects",
            ));
        }
        if p.revision_kind(iid, target)? == "source" && !p.sha.eq_ignore_ascii_case(&head) {
            return Err(invalid("Pipeline is for a different source commit"));
        }
    }
    Ok(Pin {
        mr: number(mr, "id")?,
        target,
        source,
        head,
        pipeline,
    })
}

impl GitLab {
    pub fn mr_pipeline(&self, selector: &str, expected: Option<&str>) -> io::Result<Value> {
        if let Some(s) = expected {
            sha(s)?;
        }
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let read_mr = || self.show(Resource::MergeRequest, &iid.to_string());
        let first = pin(&read_mr()?, &self.instance, &self.project, iid)?;
        if expected.is_some_and(|v| !v.eq_ignore_ascii_case(&first.head)) {
            return Err(invalid("MR head differs from the expected commit"));
        }
        let mut report = json!({"iid":iid,"headSha":first.head,"targetProjectId":first.target,"sourceProjectId":first.source,
            "pipeline":null,"jobs":[],"bridges":[],"jobStatusCounts":{}});
        if let Some(p) = &first.pipeline {
            let mut base = self.base.clone();
            // Never follow pipeline.web_url, downstream projects or caller-provided URLs.
            base.path_segments_mut()
                .unwrap()
                .pop()
                .push(&p.project_id.to_string())
                .push("pipelines")
                .push(&p.id.to_string());
            let data: Value = api::read_json(self.send(Method::GET, base.clone(), None)?)?;
            if serde_json::from_value::<Pipeline>(data.clone())? != *p {
                return Err(invalid("GitLab pipeline identity changed"));
            }
            let git_ref = &p.branch;
            let kind = p.revision_kind(iid, first.target)?;
            report["pipeline"] = json!({"id":p.id,"projectId":p.project_id,"sha":p.sha,"ref":git_ref,"kind":kind,"status":string(&data,"status")?});
            let jobs = self.pipeline_rows(&base, p, false)?;
            let mut counts = BTreeMap::new();
            for j in &jobs {
                *counts.entry(string(j, "status")?).or_insert(0usize) += 1;
            }
            report["jobStatusCounts"] = json!(counts);
            report["jobs"] = Value::Array(jobs);
            report["bridges"] = Value::Array(self.pipeline_rows(&base, p, true)?);
        }
        let final_mr = read_mr()?;
        if pin(&final_mr, &self.instance, &self.project, iid)? != first {
            return Err(invalid(
                "MR head or selected pipeline changed during observation",
            ));
        }
        if first.pipeline.is_some() {
            report["pipeline"]["status"] = string(selected_pipeline(&final_mr)?, "status")?.into();
        }
        Ok(report)
    }
    fn pipeline_rows(&self, base: &Url, p: &Pipeline, bridges: bool) -> io::Result<Vec<Value>> {
        const PAGE: usize = 100;
        const LIMIT: usize = 1000;
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut expected = None;
        let segment = if bridges { "bridges" } else { "jobs" };
        for page in 1..=LIMIT / PAGE + 1 {
            let mut url = base.clone();
            url.path_segments_mut().unwrap().push(segment);
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let response = self.send(Method::GET, url, None)?;
            let header = |name: &str| -> io::Result<Option<&str>> {
                response
                    .headers()
                    .get(name)
                    .map(|v| {
                        v.to_str()
                            .map_err(|_| invalid("Invalid GitLab pagination header"))
                    })
                    .transpose()
            };
            if let Some(total) = header("x-total")?.filter(|s| !s.is_empty()) {
                let total: usize = total
                    .parse()
                    .map_err(|_| invalid("Invalid GitLab job count"))?;
                if total > LIMIT || expected.replace(total).is_some_and(|old| old != total) {
                    return Err(invalid("GitLab job count changed or exceeds 1000"));
                }
            }
            let more = match header("x-next-page")? {
                Some("") => Some(false),
                Some(v) if v.parse::<usize>() == Ok(page + 1) => Some(true),
                Some(_) => return Err(invalid("Unexpected next GitLab pipeline page")),
                None => None,
            };
            let total_pages = header("x-total-pages")?
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.parse::<usize>()
                        .map_err(|_| invalid("Invalid GitLab page count"))
                })
                .transpose()?;
            if total_pages.is_some_and(|n| {
                n > LIMIT / PAGE
                    || (n > 0 && page > n)
                    || more.is_some_and(|more| more != (page < n))
            }) {
                return Err(invalid("Inconsistent GitLab page count"));
            }
            let more = more.or_else(|| total_pages.map(|n| page < n));
            let rows: Vec<Value> = api::read_json(response)?;
            let size = rows.len();
            if size > PAGE || items.len() + size > LIMIT {
                return Err(invalid(
                    "GitLab pipeline jobs exceed the page or collection limit",
                ));
            }
            for raw in rows {
                let id = number(&raw, "id")?;
                if !seen.insert(id) {
                    return Err(invalid("Repeated GitLab job ID during pagination"));
                }
                if serde_json::from_value::<Pipeline>(raw["pipeline"].clone())? != *p
                    || raw["commit"]["id"]
                        .as_str()
                        .is_some_and(|s| !s.eq_ignore_ascii_case(&p.sha))
                {
                    return Err(invalid(
                        "GitLab job belongs to a different pipeline or commit",
                    ));
                }
                let mut item = json!({"id":id,"name":string(&raw,"name")?,"stage":string(&raw,"stage")?,
                    "status":string(&raw,"status")?,"allowFailure":raw["allow_failure"].as_bool().ok_or_else(||invalid("Missing GitLab job failure policy"))?});
                if bridges && !raw["downstream_pipeline"].is_null() {
                    let child = &raw["downstream_pipeline"];
                    item["downstream"] = json!({"id":number(child,"id")?,"projectId":number(child,"project_id")?,"status":string(child,"status")?});
                }
                items.push(item);
            }
            let next = more.unwrap_or_else(|| expected.map_or(size == PAGE, |n| items.len() < n));
            if expected.is_some_and(|n| n < items.len() || next != (items.len() < n))
                || (size == 0 && next)
            {
                return Err(invalid("Incomplete GitLab pipeline job pages"));
            }
            if !next {
                return Ok(items);
            }
        }
        Err(invalid("GitLab pipeline jobs exceeded the page limit"))
    }
}

#[cfg(test)]
mod tests;
