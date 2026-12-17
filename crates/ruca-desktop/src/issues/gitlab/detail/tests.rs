use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;

const MR: &str = "https://gitlab.example/team/demo/-/merge_requests/7";
const ISSUE: &str = "https://gitlab.example/team/demo/-/issues/7";

struct Fixture {
    details: Details,
    item: Item,
    kind: Kind,
    open: Option<String>,
}

fn fixture(kind: Kind) -> Harness<'static, Fixture> {
    let url = if kind == Kind::MergeRequests {
        MR
    } else {
        ISSUE
    };
    let item = super::super::parse(
        kind,
        &json!({
            "id":112, "iid":7, "title":"Read the guide", "description":"Example body",
            "web_url":url, "sha":"a".repeat(40),
        }),
    )
    .unwrap();
    let mut details = Details::new(0);
    details.comments.data = Some(json!({"items":[]}));
    details.files.data = Some(Vec::new());
    details.pipeline.data = Some(json!({"pipeline":null,"jobs":[],"bridges":[]}));
    let state = Fixture {
        details,
        item,
        kind,
        open: None,
    };
    let mut markdown = egui_commonmark::CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(780.0, 600.0))
        .build_ui_state(
            move |ui, state: &mut Fixture| {
                if let Some(url) = state.details.show(
                    ui,
                    Path::new("unused"),
                    state.kind,
                    &state.item,
                    &mut markdown,
                ) {
                    state.open = Some(url);
                }
            },
            state,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(2);
    h
}

fn click(h: &mut Harness<'_, Fixture>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn issue_conversation_keeps_thread_replies_and_links_only_on_click() {
    let mut h = fixture(Kind::Issues);
    h.get_by_label("Description");
    assert!(h.query_by_label("Files").is_none());
    assert!(h.query_by_label("Pipeline").is_none());
    click(&mut h, "Conversation");
    h.get_by_label("No comments yet.");
    h.state_mut().details.comments.data = Some(json!({"nextPage":2, "items":[{"notes":[
        {"id":100,"system":true,"body":"Edited labels"},
        {"id":101,"author":{"username":"alice"},"created_at":"2026-12-01T00:00:00Z","body":"Check the introduction",
         "resolvable":true,"resolved":true,"position":{"new_path":"guide.md","new_line":3}},
        {"author":{"username":"bob"},"body":"Updated"}
    ]}]}));
    h.run_steps(3);
    h.get_by_label("@alice");
    h.get_by_label("@bob");
    h.get_by_label("Resolved");
    h.get_by_label("guide.md:3");
    h.get_by_label("Next");
    assert!(h.query_by_label("Edited labels").is_none());
    assert!(h.state().open.is_none());
    click(&mut h, "Open comment");
    assert_eq!(
        h.state().open.as_deref(),
        Some("https://gitlab.example/team/demo/-/issues/7#note_101")
    );
}

#[test]
fn merge_request_files_show_hunks_renames_and_unavailable_diffs() {
    let mut h = fixture(Kind::MergeRequests);
    click(&mut h, "Files");
    h.get_by_label("No changed files.");
    h.state_mut().details.files.data = Some(
        files(&json!({"files":[
            {"path":"guide.md","oldPath":"notes.md","status":"renamed","additions":1,"deletions":1,
                "diff":"@@ -1 +1 @@\n-before\n+after\n"},
            {"path":"image.png","status":"added","additions":0,"deletions":0,"isBinary":true}
        ]}))
        .unwrap(),
    );
    h.run_steps(3);
    for label in [
        "guide.md",
        "from notes.md",
        "+1",
        "−1",
        "-before",
        "+after",
        "Diff content unavailable.",
    ] {
        h.get_by_label(label);
    }
    h.state_mut().details.files.error = Some("Refresh unavailable".into());
    h.run_steps(2);
    h.get_by_label("Refresh unavailable");
    h.get_by_label("Retry");
    h.get_by_label("+after");
    assert!(files(&json!({"files":[{"path":"a"}]})).is_err());
    assert!(h.state().open.is_none());
}

#[test]
fn only_target_project_jobs_offer_traces_and_links() {
    let mut h = fixture(Kind::MergeRequests);
    click(&mut h, "Pipeline");
    h.get_by_label("No pipeline runs for this MR.");
    h.state_mut().details.pipeline.data = Some(json!({
        "targetProjectId":8, "sourceProjectId":4,
        "pipeline":{"id":23,"projectId":8,"status":"running","kind":"merged_result","ref":"refs/merge-requests/7/merge","sha":"a".repeat(40)},
        "jobs":[{"id":51,"stage":"test","name":"Desktop","status":"failed","allowFailure":true}],
        "bridges":[{"id":61,"stage":"deploy","name":"Preview","status":"running","downstream":{"id":34,"status":"pending"}}]
    }));
    h.run_steps(2);
    for label in [
        "Pipeline #23",
        "Merged result",
        "Desktop",
        "Allowed to fail",
        "Preview",
        "→ #34",
        "Show log",
    ] {
        h.get_by_label(label);
    }
    assert!(h.state().open.is_none());
    click(&mut h, "Open pipeline");
    assert_eq!(
        h.state().open.as_deref(),
        Some("https://gitlab.example/team/demo/-/pipelines/23")
    );
    click(&mut h, "Open job");
    assert_eq!(
        h.state().open.as_deref(),
        Some("https://gitlab.example/team/demo/-/jobs/51")
    );
    h.state_mut().details.trace = Some((
        51,
        Read {
            data: Some("compile failed".into()),
            ..Default::default()
        },
    ));
    h.run_steps(2);
    h.get_by_label("compile failed");
    click(&mut h, "Hide log");
    assert!(h.query_by_label("compile failed").is_none());
    h.state_mut().details.pipeline.data.as_mut().unwrap()["pipeline"]["projectId"] = json!(4);
    h.run_steps(2);
    for label in ["Show log", "Open job", "Open pipeline"] {
        assert!(h.query_by_label(label).is_none());
    }
}

#[test]
fn a_failed_read_retries_without_losing_the_previous_result() {
    let mut state = Read::<String> {
        data: Some("Earlier snapshot".into()),
        error: Some("Offline".into()),
        ..Default::default()
    };
    let mut runs = 0;
    let mut h = Harness::builder().build_ui_state(
        |ui, data: &mut (&mut Read<String>, &mut i32)| {
            let ctx = ui.ctx().clone();
            if let Some(value) = data.0.show(ui, "Loading…", false, || {
                *data.1 += 1;
                Job::start(&ctx, || Ok("Latest snapshot".to_owned()))
            }) {
                ui.label(value.as_str());
            }
        },
        (&mut state, &mut runs),
    );
    h.get_by_label("Offline");
    h.get_by_label("Earlier snapshot");
    h.get_by_label("Retry").click();
    for _ in 0..100 {
        h.run_steps(2);
        if h.query_by_label("Latest snapshot").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.get_by_label("Latest snapshot");
    assert!(h.query_by_label("Offline").is_none());
    assert_eq!(*h.state().1, 1);
}
