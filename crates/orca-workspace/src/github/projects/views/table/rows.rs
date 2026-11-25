use super::{Value, drift, io, json, node_id};
use serde_json::Map;

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| !r.is_null())
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn user(v: &Value) -> Option<Value> {
    Some(
        json!({"login":v["login"].as_str()?,"name":v["name"].as_str(),"avatarUrl":v["avatarUrl"].as_str()}),
    )
}
fn label(v: &Value) -> Option<Value> {
    Some(json!({"name":v["name"].as_str()?,"color":text(&v["color"])}))
}
fn link(v: &Value) -> Option<Value> {
    Some(
        json!({"number":v["number"].as_u64()?,"title":v["title"].as_str()?,"url":v["url"].as_str()?}),
    )
}
fn issue_type(v: &Value) -> Option<Value> {
    Some(
        json!({"id":v["id"].as_str()?,"name":v["name"].as_str()?,"color":v["color"].as_str(),"description":v["description"].as_str()}),
    )
}
fn progress(v: &Value) -> Option<Value> {
    Some(
        json!({"completed":v["completed"].as_u64()?,"total":v["total"].as_u64()?,"percentCompleted":v["percentCompleted"].as_u64()?}),
    )
}
fn field(v: &Value) -> Option<Value> {
    let id = v["id"].as_str()?;
    let name = v["name"].as_str()?;
    let ty = v["dataType"]
        .as_str()
        .or(v["__typename"].as_str())
        .unwrap_or_default();
    match ty {
        "ProjectV2SingleSelectField" | "SINGLE_SELECT" => {
            let opt=v["options"].as_array().into_iter().flatten().filter_map(|o|Some(json!({"id":o["id"].as_str()?,"name":o["name"].as_str()?,"color":text(&o["color"])}))).collect::<Vec<_>>();
            Some(
                json!({"kind":"single-select","id":id,"name":name,"dataType":"SINGLE_SELECT","options":opt}),
            )
        }
        "ProjectV2IterationField" | "ITERATION" => {
            let mut iterations = Vec::new();
            for (key, completed) in [("completedIterations", true), ("iterations", false)] {
                for it in v["configuration"][key].as_array().into_iter().flatten() {
                    if let (Some(id), Some(title)) = (it["id"].as_str(), it["title"].as_str()) {
                        iterations.push(json!({"id":id,"title":title,"duration":it["duration"].as_u64().unwrap_or(0),"startDate":text(&it["startDate"]),"completed":completed}));
                    }
                }
            }
            Some(
                json!({"kind":"iteration","id":id,"name":name,"dataType":"ITERATION","iterations":iterations}),
            )
        }
        _ => Some(json!({"kind":"field","id":id,"name":name,"dataType":ty})),
    }
}
pub(super) fn fields(v: &Value) -> Vec<Value> {
    nodes(v).filter_map(field).collect()
}
pub(super) fn view(v: &Value) -> io::Result<Value> {
    let id = v["id"]
        .as_str()
        .filter(|s| node_id(s))
        .ok_or_else(|| drift("Missing view ID"))?;
    let layout = v["layout"]
        .as_str()
        .ok_or_else(|| drift("Missing view layout"))?;
    let sort = nodes(&v["sortByFields"])
        .filter_map(|s| {
            let d = s["direction"]
                .as_str()
                .filter(|d| matches!(*d, "ASC" | "DESC"))?;
            Some(json!({"direction":d,"field":field(&s["field"])?}))
        })
        .collect::<Vec<_>>();
    let mut selected = json!({"id":id,"number":v["number"].as_u64().unwrap_or(0),"name":text(&v["name"]),"layout":layout,
        "filter":text(&v["filter"]),"fields":fields(&v["fields"]),"groupByFields":fields(&v["groupByFields"]),"sortByFields":sort});
    if v["verticalGroupByFields"].is_object() {
        selected["verticalGroupByFields"] = fields(&v["verticalGroupByFields"]).into();
    }
    Ok(selected)
}
fn cell(v: &Value) -> Option<(&str, Value)> {
    let id = v["field"]["id"].as_str()?;
    let mut out = match v["__typename"].as_str()? {
        "ProjectV2ItemFieldTextValue" => {
            json!({"kind":"text","fieldId":id,"text":text(&v["text"])})
        }
        "ProjectV2ItemFieldNumberValue" => {
            json!({"kind":"number","fieldId":id,"number":v["number"].as_number()?})
        }
        "ProjectV2ItemFieldDateValue" => {
            json!({"kind":"date","fieldId":id,"date":text(&v["date"])})
        }
        "ProjectV2ItemFieldSingleSelectValue" => {
            json!({"kind":"single-select","fieldId":id,"optionId":v["optionId"].as_str()?,"name":text(&v["name"]),"color":text(&v["color"])})
        }
        "ProjectV2ItemFieldIterationValue" => {
            json!({"kind":"iteration","fieldId":id,"iterationId":v["iterationId"].as_str()?,"title":text(&v["title"]),"startDate":text(&v["startDate"]),"duration":v["duration"].as_u64().unwrap_or(0)})
        }
        "ProjectV2ItemFieldLabelValue" => {
            json!({"kind":"labels","fieldId":id,"labels":nodes(&v["labels"]).filter_map(label).collect::<Vec<_>>()})
        }
        "ProjectV2ItemFieldUserValue" => {
            json!({"kind":"users","fieldId":id,"users":nodes(&v["users"]).filter_map(user).collect::<Vec<_>>()})
        }
        _ => return None,
    };
    if matches!(out["kind"].as_str(), Some("iteration" | "date"))
        && let Some(name) = v["field"]["name"].as_str()
    {
        out["fieldName"] = name.into();
    }
    Some((id, out))
}
pub(super) fn row(v: &Value, position: usize) -> io::Result<Value> {
    let id = v["id"]
        .as_str()
        .filter(|s| node_id(s))
        .ok_or_else(|| drift("Missing item ID"))?;
    if v["fieldValues"]["pageInfo"]["hasNextPage"] == true {
        return Err(drift("Item field values exceed the 100-field page"));
    }
    let c = &v["content"];
    let kind = match (v["type"].as_str(), c["__typename"].as_str()) {
        (Some("ISSUE"), Some("Issue")) => "ISSUE",
        (Some("PULL_REQUEST"), Some("PullRequest")) => "PULL_REQUEST",
        (Some("DRAFT_ISSUE"), Some("DraftIssue")) => "DRAFT_ISSUE",
        _ => "REDACTED",
    };
    let content = if kind == "REDACTED" { &Value::Null } else { c };
    let mut cells = Map::new();
    let mut links = None;
    if kind != "REDACTED" {
        for fv in nodes(&v["fieldValues"]) {
            if fv["__typename"] == "ProjectV2ItemFieldPullRequestValue" {
                let p = &fv["pullRequests"];
                let prs=nodes(p).filter_map(|v|Some(json!({"number":v["number"].as_u64()?,"title":text(&v["title"]),"url":text(&v["url"])}))).collect::<Vec<_>>();
                let count = p["totalCount"].as_u64().unwrap_or(prs.len() as u64);
                links = Some(json!({"totalCount":count,"pullRequests":prs}));
            } else if let Some((k, v)) = cell(fv) {
                cells.insert(k.into(), v);
            }
        }
    }
    let detail = json!({"number":content["number"].as_u64(),"title":if kind=="REDACTED"{"Restricted item"}else{text(&content["title"])},
        "body":if kind=="DRAFT_ISSUE"{content["body"].as_str()}else{None},"url":content["url"].as_str(),"state":if kind=="PULL_REQUEST"{content["pullState"].as_str()}else{content["state"].as_str()},"stateReason":content["stateReason"].as_str(),
        "isDraft":content["isDraft"].as_bool(),"repository":content["repository"]["nameWithOwner"].as_str(),
        "assignees":nodes(&content["assignees"]).filter_map(user).collect::<Vec<_>>(),"labels":nodes(&content["labels"]).filter_map(label).collect::<Vec<_>>(),
        "parentIssue":link(&content["parent"]),"subIssuesProgress":progress(&content["subIssuesSummary"]),"linkedPullRequests":links,"issueType":issue_type(&content["issueType"])});
    Ok(
        json!({"id":id,"itemType":kind,"content":detail,"fieldValuesByFieldId":cells,"updatedAt":text(&v["updatedAt"]),"position":position}),
    )
}
