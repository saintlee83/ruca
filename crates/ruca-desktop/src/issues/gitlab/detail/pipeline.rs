//! Pipeline and job reads for the selected merge request.

use super::{Details, Read, Selection, array, controls, string, theme};
use eframe::egui::{self, RichText, Ui};
use std::io;

const TRACE_BYTES: usize = 64 * 1024;

/// Keep the end of a long trace at a whole character boundary.
fn log_excerpt(raw: &str) -> String {
    let start = raw.ceil_char_boundary(raw.len().saturating_sub(TRACE_BYTES));
    if start == 0 {
        raw.to_owned()
    } else {
        format!("… earlier output omitted …\n{}", &raw[start..])
    }
}

/// The existing trace reader is scoped to the selected checkout. Fork
/// pipelines have their own project, where the same job ID may mean another job.
fn project_links(target: &Selection<'_>, data: &serde_json::Value) -> Option<String> {
    if data["pipeline"]["projectId"].as_u64()? != data["targetProjectId"].as_u64()? {
        return None;
    }
    let url = target.item.url.as_deref()?;
    let suffix = format!("/-/merge_requests/{}", target.item.iid?);
    url.trim_end_matches('/')
        .strip_suffix(&suffix)
        .map(str::to_owned)
}

fn status(ui: &mut Ui, value: &str, allowed: bool) {
    let p = theme::palette(ui.ctx());
    let (text, color) = match value {
        "success" => ("Passed", p.status_success),
        "failed" if allowed => ("Allowed to fail", p.status_warning),
        "failed" => ("Failed", p.destructive),
        "running" | "pending" | "manual" | "waiting_for_resource" => (value, p.status_warning),
        "" => ("Unknown", p.muted_foreground),
        _ => (value, p.muted_foreground),
    };
    ui.label(
        RichText::new(text.replace('_', " "))
            .size(12.0)
            .color(color),
    );
}

impl Details {
    pub(super) fn pipeline(
        &mut self,
        ui: &mut Ui,
        target: Selection<'_>,
        refresh: bool,
        open: &mut Option<String>,
    ) {
        let ctx = ui.ctx().clone();
        if refresh {
            self.trace = None;
        }
        let Some(data) = self.pipeline.show(ui, "Loading pipeline…", refresh, || {
            target.load(&ctx, |api, url, head| api.mr_pipeline(url, head))
        }) else {
            return;
        };
        let pipeline = &data["pipeline"];
        let Some(number) = pipeline["id"].as_u64() else {
            ui.weak("No pipeline runs for this MR.");
            return;
        };
        let project = project_links(&target, data);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Pipeline #{number}"));
            status(ui, string(&pipeline["status"]), false);
            let kind = match string(&pipeline["kind"]) {
                "merge_train" => "Merge train",
                "merged_result" => "Merged result",
                _ => "Source",
            };
            ui.weak(kind);
            if let Some(project) = &project
                && ui.link("Open pipeline").clicked()
            {
                *open = Some(format!("{project}/-/pipelines/{number}"));
            }
        });
        ui.monospace(format!(
            "{} · {}",
            string(&pipeline["ref"]),
            string(&pipeline["sha"]).chars().take(8).collect::<String>()
        ));
        if project.is_none() {
            ui.small("This pipeline belongs to a different project. Open the merge request in GitLab for its logs.");
        }
        let jobs = array(&data["jobs"]);
        let bridges = array(&data["bridges"]);
        if jobs.is_empty() && bridges.is_empty() {
            ui.weak("No jobs in this pipeline.");
        }
        for (label, rows, direct) in [
            ("Jobs", jobs, true),
            ("Downstream triggers", bridges, false),
        ] {
            if rows.is_empty() {
                continue;
            }
            controls::category(ui, label);
            for row in rows {
                let Some(id) = row["id"].as_u64() else {
                    continue;
                };
                ui.push_id((number, direct, id), |ui| {
                    let expanded =
                        direct && self.trace.as_ref().is_some_and(|(shown, _)| *shown == id);
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(string(&row["name"]));
                        ui.weak(string(&row["stage"]));
                        status(ui, string(&row["status"]), row["allowFailure"] == true);
                        if !direct {
                            if let Some(child) = row["downstream"]["id"].as_u64() {
                                ui.weak(format!("→ #{child}"));
                                status(ui, string(&row["downstream"]["status"]), false);
                            }
                        } else if let Some(project) = &project {
                            if ui.link("Open job").clicked() {
                                *open = Some(format!("{project}/-/jobs/{id}"));
                            }
                            if controls::ghost_button(
                                ui,
                                true,
                                if expanded { "Hide log" } else { "Show log" },
                            )
                            .clicked()
                            {
                                self.trace = (!expanded).then(|| (id, Read::default()));
                            }
                        }
                    });
                    if direct
                        && project.is_some()
                        && let Some((_, trace)) =
                            self.trace.as_mut().filter(|(shown, _)| *shown == id)
                        && let Some(log) = trace.show(ui, "Loading job log…", false, || {
                            target.load(&ctx, move |api, _, _| {
                                let result = api.job_trace(id)?;
                                let raw = result["trace"].as_str().ok_or_else(|| {
                                    io::Error::other("GitLab returned no trace text.")
                                })?;
                                Ok(log_excerpt(raw))
                            })
                        })
                    {
                        if log.is_empty() {
                            ui.weak("Empty job log.");
                        } else {
                            egui::ScrollArea::both()
                                .id_salt("trace")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(log.as_str()).monospace().size(11.5),
                                        )
                                        .extend()
                                        .selectable(true),
                                    );
                                });
                        }
                    }
                    ui.separator();
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_logs_keep_the_failure_line_and_never_split_a_codepoint() {
        assert_eq!(log_excerpt("short"), "short");
        let raw = format!("{}\nfailed", "한".repeat(TRACE_BYTES));
        let excerpt = log_excerpt(&raw);
        assert!(excerpt.starts_with("… earlier output omitted …\n한"));
        assert!(excerpt.ends_with("\nfailed"));
        assert!(excerpt.len() < TRACE_BYTES + 64);
    }
}
