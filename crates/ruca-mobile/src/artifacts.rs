//! All artifact content is displayed as escaped text. A page transition
//! carries a selection, never an invitation, public URL or preview body.
use super::{Response, SavedHost, button, escape, render, render_page};
use ruca_remote::{MobileArtifact, MobileEdition, MobilePage, MobilePreview};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    view: String,
    after: Option<String>,
    edition: Option<MobileEdition>,
}

impl Selection {
    fn parse(view: String, action: &str, value: &str) -> Option<Self> {
        if action == "artifacts" && value.is_empty() {
            return Some(Self {
                view,
                after: None,
                edition: None,
            });
        }
        if value.len() > 1024 {
            return None;
        }
        let s: Self = serde_json::from_str(value).ok()?;
        (view == s.view
            && matches!(
                (action, s.edition.is_some()),
                ("artifact-page", false) | ("artifact-preview", true)
            ))
        .then_some(s)
    }

    fn button(&self, label: &str) -> String {
        let action = if self.edition.is_some() {
            "artifact-preview"
        } else {
            "artifact-page"
        };
        let data = escape(&serde_json::to_string(self).expect("selection"));
        format!(
            r#"<button type="button" data-action="{action}" data-value="{data}">{label}</button>"#
        )
    }
}

fn describe(out: &mut String, item: &MobileArtifact, heading: &str) {
    let fallback = item.edition.slug.to_string();
    let title = item
        .title
        .as_deref()
        .into_iter()
        .chain([item.original_file_name.as_str()])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(&fallback);
    let kind = if item.source_content_type == "text/html" {
        "HTML"
    } else {
        "Markdown"
    };
    let _ = write!(
        out,
        r#"<{heading}><bdi>{}</bdi></{heading}><span class="type">{kind} · Revision {}</span>"#,
        escape(title),
        item.edition.revision
    );
    if title != item.original_file_name {
        let _ = write!(
            out,
            "<small><bdi>{}</bdi></small>",
            escape(&item.original_file_name)
        );
    }
    let _ = write!(
        out,
        "<small>Updated <time>{}</time><br>Expires <time>{}</time></small>",
        escape(&item.updated_at),
        escape(&item.expires_at)
    );
}

fn list(mut selection: Selection, page: Option<MobilePage>) -> String {
    let Some(page) = page else {
        return "<p>Artifact sharing is unavailable for this phone. Ask the owner to enable it on the host.</p>".into();
    };
    let mut out = String::from("<h2>Shared artifacts</h2>");
    if page.artifacts.is_empty() {
        out.push_str("<p>No active links on this page.</p>");
    } else {
        out.push_str("<ul>");
        for item in page.artifacts {
            let _ = write!(out, r#"<li data-expires="{}">"#, escape(&item.expires_at));
            describe(&mut out, &item, "h3");
            selection.edition = Some(item.edition);
            out += &selection.button("Read preview");
            out.push_str("</li>");
        }
        out.push_str("</ul>");
    }
    out.push_str(r#"<div class="actions">"#);
    if selection.after.is_some() {
        out += &button("artifacts", "First page");
    }
    if let Some(cursor) = page.next_cursor {
        selection.after = Some(cursor);
        selection.edition = None;
        out += &selection.button("Next page");
    }
    out.push_str("</div>");
    out
}

fn preview(mut selection: Selection, doc: MobilePreview) -> String {
    selection.edition = None;
    let mut out = selection.button("Back to list");
    let _ = write!(
        out,
        r#"<article data-expires="{}">"#,
        escape(&doc.artifact.expires_at)
    );
    describe(&mut out, &doc.artifact, "h2");
    out.push_str(r#"<p class="notice">Static text. Links and scripts are disabled.</p>"#);
    if doc.text.trim().is_empty() {
        out.push_str("<p>No static text to display.</p>");
    } else {
        let _ = write!(
            out,
            r#"<div class="preview" dir="auto" aria-live="off">{}</div>"#,
            escape(&doc.text)
        );
    }
    if doc.truncated {
        out.push_str("<p>Preview shortened. View the full document on the host.</p>");
    }
    out.push_str("</article>");
    out
}

pub(super) async fn read(action: &str, value: &str, host: &SavedHost) -> Response {
    let profile = &host.profile;
    let error = |why| render(Some(profile), "artifacts", None, Some(why));
    let Ok(view) = profile.selection_id(&host.name) else {
        return error("This host does not support shared artifacts.");
    };
    let Some(s) = Selection::parse(view, action, value) else {
        return error("Select this host’s artifacts again.");
    };
    let content = if let Some(edition) = &s.edition {
        match profile.artifact_preview(edition).await {
            Ok(doc) => preview(s, doc),
            Err(_) => {
                return error(
                    "Preview unavailable. Tap Artifacts to check the current list and access.",
                );
            }
        }
    } else {
        match profile.artifact_page(s.after.as_deref()).await {
            Ok(page) => list(s, page),
            Err(_) => {
                return error(
                    "Could not refresh artifacts. Check the selected host and pairing, then tap Artifacts again.",
                );
            }
        }
    };
    let body = format!(
        r#"<section class="artifacts">{content}<p class="hint">Snapshot · Tap Artifacts to check for changes or withdrawn links.</p></section>"#
    );
    render_page(
        Some(profile),
        "artifacts",
        None,
        None,
        Some((&host.name, &body)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn artifact() -> MobileArtifact {
        serde_json::from_value(json!({
            "slug":"0a6372d6-f613-4b48-b31a-d5fb26acb42d","revision":7,
            "shareId":"a".repeat(64),"originalFileName":"<doc> & \"file\".md",
            "title":"<img src=x>한글 🙂","sourceContentType":"text/markdown",
            "updatedAt":"2026-12-01T12:30:00.000Z","expiresAt":"2027-01-02T20:20:10.000Z"
        }))
        .unwrap()
    }

    #[test]
    fn page_controls_bind_the_host_and_edition_without_putting_content_in_the_action() {
        let row = artifact();
        let start = Selection::parse("phone".into(), "artifacts", "").unwrap();
        let first = list(
            start,
            Some(MobilePage {
                next_cursor: Some(row.edition.slug.to_string()),
                artifacts: vec![row],
            }),
        );
        assert!(first.contains("Read preview") && first.contains("Next page"));
        assert!(first.contains("&lt;img src=x&gt;한글 🙂"));
        assert!(first.contains("&lt;doc&gt; &amp; &quot;file&quot;.md"));
        assert!(!first.contains("<img"));
        let actions = first
            .split("data-value=\"")
            .skip(1)
            .map(|tail| tail.split_once('"').unwrap().0.replace("&quot;", "\""))
            .collect::<Vec<_>>();
        assert_eq!(actions.len(), 2);
        for value in &actions {
            assert!(!value.contains("img") && !value.contains("file") && !value.contains("https:"));
        }
        let select = |view: &str, action: &str, index: usize| {
            Selection::parse(view.into(), action, &actions[index])
        };
        assert!(select("other", "artifact-preview", 0).is_none());
        assert!(select("phone", "artifact-page", 0).is_none());
        assert!(select("phone", "artifact-preview", 1).is_none());
        let page = select("phone", "artifact-page", 1).unwrap();
        assert_eq!(page.after, Some(artifact().edition.slug.to_string()));
        assert!(
            list(
                page,
                Some(MobilePage {
                    artifacts: vec![],
                    next_cursor: None
                })
            )
            .contains("First page")
        );
        let item = select("phone", "artifact-preview", 0).unwrap();
        assert_eq!(item.edition, Some(artifact().edition));
        let body = preview(
            item,
            MobilePreview {
                artifact: artifact(),
                text: "</div><script>run()</script> & 🐳".into(),
                truncated: true,
            },
        );
        assert!(body.contains("Preview shortened") && body.contains("Back to list"));
        assert!(body.contains("&lt;/div&gt;&lt;script&gt;run()&lt;/script&gt; &amp; 🐳"));
        assert!(body.contains("data-expires=\"2027-01-02T20:20:10.000Z\""));
        assert!(!body.contains("<script") && !body.contains("<img"));
    }

    #[test]
    fn disabled_and_empty_pages_are_distinct_and_do_not_offer_an_old_selection() {
        for page in [
            None,
            Some(MobilePage {
                artifacts: vec![],
                next_cursor: None,
            }),
        ] {
            let disabled = page.is_none();
            let html = list(
                Selection::parse("host".into(), "artifacts", "").unwrap(),
                page,
            );
            assert_eq!(html.contains("unavailable"), disabled);
            assert_eq!(html.contains("No active links"), !disabled);
            assert!(!html.contains("artifact-preview"));
        }
        assert!(Selection::parse("host".into(), "artifacts", "stale").is_none());
        assert!(Selection::parse("host".into(), "artifact-page", &"x".repeat(1025)).is_none());
    }
}
