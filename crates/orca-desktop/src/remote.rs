use eframe::egui::{self, RichText};
use orca_remote::{Offer, Query, inspect};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
};
use tokio::sync::oneshot;

type Reply = Result<Report, &'static str>;
const ROW_LIMIT: usize = 512;

enum Report {
    Status(Vec<(&'static str, String)>),
    Rows {
        title: &'static str,
        rows: Vec<(String, String, String)>,
        total: usize,
        partial: bool,
    },
}

fn field(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .map(|s| s.chars().filter(|c| !c.is_control()).take(1024).collect())
}

fn display_reply(query: Query, reply: &Value) -> Reply {
    if reply["ok"] != true {
        return Err(
            "The host rejected this read request. Check the access link and its permissions.",
        );
    }
    let result = &reply["result"];
    if !result.is_object() {
        return Err("The host returned an invalid result.");
    }
    if matches!(query, Query::Status) {
        let runtime = field(result, "runtimeId")
            .or_else(|| field(&reply["_meta"], "runtimeId"))
            .ok_or("Missing runtime identity.")?;
        let mut rows = vec![("Runtime", runtime)];
        for (key, label) in [
            ("machineName", "Machine"),
            ("hostPlatform", "Platform"),
            ("appVersion", "Orca version"),
            ("graphStatus", "Graph status"),
            ("deviceScope", "Access scope"),
        ] {
            if let Some(value) = field(result, key) {
                rows.push((label, value));
            }
        }
        for (key, label) in [
            ("runtimeProtocolVersion", "Runtime protocol"),
            ("liveTabCount", "Live tabs"),
            ("liveLeafCount", "Live panes"),
        ] {
            if let Some(value) = result[key].as_u64() {
                rows.push((label, value.to_string()));
            }
        }
        return Ok(Report::Status(rows));
    }
    let (key, title, detail) = match query {
        Query::Repositories => ("repos", "Projects", "kind"),
        Query::Worktrees => ("worktrees", "Worktrees", "branch"),
        Query::Status => unreachable!(),
    };
    let items = result[key]
        .as_array()
        .ok_or("The host returned an invalid project or worktree list.")?;
    let mut rows = Vec::with_capacity(items.len().min(ROW_LIMIT));
    for item in items.iter().take(ROW_LIMIT) {
        let path = field(item, "path").ok_or("The host returned a row without a directory.")?;
        let name = field(item, "displayName")
            .filter(|s| !s.is_empty())
            .or_else(|| field(item, "id"))
            .unwrap_or_default();
        rows.push((name, field(item, detail).unwrap_or_default(), path));
    }
    let total = result["totalCount"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(items.len())
        .max(items.len());
    let partial = total > rows.len() || result["truncated"] == true;
    Ok(Report::Rows {
        title,
        rows,
        total,
        partial,
    })
}

fn read_link(path: &Path) -> Result<Offer, &'static str> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options
        .open(path)
        .map_err(|_| "Could not open the selected access-link file.")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Select a regular access-link file.");
    }
    Offer::read(file)
        .map_err(|_| "The file must contain a valid direct v2 runtime access link or pairing code.")
}

#[derive(Default)]
pub struct Remote {
    pub open: bool,
    file: Option<PathBuf>,
    pending: Option<oneshot::Receiver<Reply>>,
    reply: Option<Reply>,
}

impl Remote {
    fn request(&mut self, query: Query, ctx: &egui::Context) {
        let Some(path) = self.file.clone() else {
            return;
        };
        let (mut tx, receiver) = oneshot::channel();
        self.pending = Some(receiver);
        self.reply = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut run = || -> Reply {
                let offer = read_link(&path)?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Could not initialize the connection.")?;
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = tx.closed() => Err("Request cancelled."),
                        response = inspect(offer, query) => {
                            let response = response.map_err(|_| "The authenticated request failed. Check host availability and the access link.")?;
                            display_reply(query, &response)
                        }
                    }
                })
            };
            // Only display fields leave the worker. The access link and raw response stay local to the request.
            let reply = run();
            if tx.send(reply).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if let Some(pending) = &mut self.pending {
            match pending.try_recv() {
                Ok(reply) => {
                    self.reply = Some(reply);
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.reply = Some(Err("The request stopped unexpectedly."));
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => (),
            }
        }
        let mut open = true;
        egui::Window::new("Remote runtime")
            .open(&mut open)
            .default_size([580.0, 380.0])
            .show(ctx, |ui| {
                let label = if self.file.is_some() {
                    "Change access-link file…"
                } else {
                    "Choose access-link file…"
                };
                if ui.button(label).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    self.file = Some(path);
                    self.pending = None;
                    self.reply = None;
                }
                if self.file.is_none() {
                    return;
                }
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        for (query, label) in [
                            (Query::Status, "Status"),
                            (Query::Repositories, "Projects"),
                            (Query::Worktrees, "Worktrees"),
                        ] {
                            if ui.button(label).clicked() {
                                self.request(query, ctx);
                            }
                        }
                    });
                });
                if self.pending.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading from host…");
                    });
                }
                match &self.reply {
                    Some(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, *error);
                    }
                    Some(Ok(Report::Status(fields))) => {
                        ui.separator();
                        ui.heading("Runtime status");
                        egui::Grid::new("remote-status").show(ui, |ui| {
                            for (name, value) in fields {
                                ui.label(*name);
                                ui.label(value);
                                ui.end_row();
                            }
                        });
                    }
                    Some(Ok(Report::Rows {
                        title,
                        rows,
                        total,
                        partial,
                    })) => {
                        ui.separator();
                        ui.heading(*title);
                        if *total > rows.len() {
                            ui.weak(format!(
                                "Showing {} of {total} reported entries.",
                                rows.len()
                            ));
                        } else if *partial {
                            ui.weak("The host returned a partial list.");
                        }
                        if rows.is_empty() {
                            ui.weak("No entries returned by this host.");
                        }
                        egui::ScrollArea::vertical().id_salt(title).show(ui, |ui| {
                            for (name, detail, path) in rows {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(name);
                                    if !detail.is_empty() {
                                        ui.weak(detail);
                                    }
                                });
                                ui.label(RichText::new(path).monospace());
                                ui.separator();
                            }
                        });
                    }
                    None => (),
                }
            });
        if !open {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remote_projects_only_display_project_fields_and_rpc_errors_stay_private() {
        let reply = json!({"ok":true,"result":{"repos":[{"displayName":"프로젝트","path":"/work","kind":"folder","hookSettings":{"deviceToken":"private"}}]}});
        let Ok(Report::Rows {
            rows,
            total,
            partial,
            ..
        }) = display_reply(Query::Repositories, &reply)
        else {
            panic!("expected project rows");
        };
        assert_eq!(
            rows,
            vec![("프로젝트".into(), "folder".into(), "/work".into())]
        );
        assert_eq!((total, partial), (1, false));
        let error = display_reply(
            Query::Status,
            &json!({"ok":false,"error":{"message":"raw credential"}}),
        )
        .err()
        .unwrap();
        assert!(!error.contains("raw credential"));
    }

    #[test]
    fn status_and_truncated_worktree_results_use_the_runtime_contract() {
        let status = json!({"ok":true,"_meta":{"runtimeId":"host"},"result":{"liveTabCount":3,"remoteControl":{"deviceToken":"secret"}}});
        let Ok(Report::Status(fields)) = display_reply(Query::Status, &status) else {
            panic!("expected status");
        };
        assert_eq!(
            fields,
            [("Runtime", "host".into()), ("Live tabs", "3".into())]
        );
        let trees = json!({"ok":true,"result":{"truncated":true,"totalCount":2,"worktrees":[{"displayName":"Docs","branch":"docs","path":"/home/docs"}]}});
        let Ok(Report::Rows {
            rows,
            total,
            partial,
            ..
        }) = display_reply(Query::Worktrees, &trees)
        else {
            panic!("expected worktrees");
        };
        assert_eq!(rows, [("Docs".into(), "docs".into(), "/home/docs".into())]);
        assert_eq!((total, partial), (2, true));
    }
}
