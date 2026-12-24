//! Orca's `/mcp` tray over the composer: how the MCP servers of the chat's latest turn are doing,
//! as its agent said. Signing in, reconnecting and turning a server off are the agent's own.
use super::{Provider, appearance};
use crate::{controls, icons::Icon};
use eframe::egui::{self, Align, Frame, Label, Layout, Margin, RichText, Sense, vec2};
use ruca_sessions::chat::mcp_servers::{Server, Status};

#[derive(Default)]
pub(super) struct Tray {
    pub open: bool,
    /// None until the latest turn's agent reported.
    pub servers: Option<Vec<Server>>,
}

/// The agents that tell of their MCP servers.
pub(super) fn told_by(agent: Provider) -> bool {
    matches!(agent, Provider::Claude | Provider::Codex)
}

/// Orca's headings for where Claude found a server.
fn source(source: &str) -> &str {
    match source {
        "claudeai" => "claude.ai",
        "project" => "Project",
        "local" => "Local",
        "user" => "User",
        "dynamic" => "Session",
        "plugin" => "Plugin",
        other => other,
    }
}

/// `active` is whether the turn still runs.
fn status(server: &Server, agent: Provider, active: bool) -> String {
    match server.status {
        Status::Connected => match server.tools {
            Some(1) => "1 tool".into(),
            Some(count) => format!("{count} tools"),
            None => "Connected".into(),
        },
        Status::Connecting if active => "Connecting…".into(),
        Status::Connecting => "Not connected before the turn ended".into(),
        Status::NeedsSignIn if agent == Provider::Codex => {
            "Needs sign-in. Run codex mcp login in a terminal.".into()
        }
        Status::NeedsSignIn => "Needs sign-in. Continue this chat in its CLI and run /mcp.".into(),
        Status::Failed => match &server.error {
            Some(error) => format!("Failed: {error}"),
            None => "Failed".into(),
        },
        Status::Disabled => "Disabled".into(),
        Status::Used => "Used in this turn".into(),
        Status::Unknown => "Status unknown".into(),
    }
}

/// What the header says after its title, and whether it is a warning.
fn summary(servers: Option<&[Server]>, active: bool, sent: bool) -> Vec<(String, bool)> {
    let servers = match servers {
        None if active => return vec![("Loading…".into(), false)],
        None if sent => return vec![("Nothing reported for the last message".into(), false)],
        None => return vec![("Connect when you send your next message".into(), false)],
        Some([]) => return vec![("None set up for this chat".into(), false)],
        Some(servers) => servers,
    };
    let count = |status| servers.iter().filter(|s| s.status == status).count();
    let sign_in = match count(Status::NeedsSignIn) {
        1 => "needs sign-in",
        _ => "need sign-in",
    };
    [
        (Status::Connected, "connected"),
        (Status::NeedsSignIn, sign_in),
        (Status::Failed, "failed"),
        (Status::Used, "used"),
    ]
    .into_iter()
    .filter(|(status, _)| count(*status) > 0)
    .map(|(status, word)| {
        let text = format!("{} {word}", count(status));
        (text, status == Status::NeedsSignIn)
    })
    .collect()
}

impl Tray {
    /// `sent` is whether the chat has a turn, and `active` whether its latest one still runs.
    pub fn show(&mut self, ui: &mut egui::Ui, agent: Provider, sent: bool, active: bool) {
        if !self.open || !told_by(agent) {
            return;
        }
        let p = appearance::palette(ui);
        let faint = |text: &str| RichText::new(text).size(12.0).color(p.muted_foreground);
        let frame = Frame::new()
            .fill(p.card)
            .stroke(p.hairline())
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 6));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close = controls::small_icon_button(ui, Icon::Close, "Close MCP servers");
                    self.open = !close.clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(RichText::new("MCP servers").size(12.0).strong());
                        for (text, warns) in summary(self.servers.as_deref(), active, sent) {
                            let text = faint(&format!("· {text}"));
                            ui.label(if warns {
                                text.color(p.status_warning)
                            } else {
                                text
                            });
                        }
                    });
                });
            });
            let servers = self.servers.as_deref().unwrap_or(&[]);
            if servers.iter().any(|server| server.status == Status::Used) {
                let only = "For this message, Codex named only the servers it used.";
                ui.add(Label::new(faint(only)).wrap());
            }
            if servers.is_empty() {
                return;
            }
            let mut sources: Vec<_> = servers.iter().map(|s| s.source.as_deref()).collect();
            sources.sort();
            sources.dedup();
            egui::ScrollArea::vertical()
                .id_salt("mcp-servers")
                .max_height(208.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for group in sources {
                        if let Some(name) = group {
                            ui.label(faint(source(name)).size(10.5));
                        }
                        for server in servers.iter().filter(|s| s.source.as_deref() == group) {
                            row(ui, server, &status(server, agent, active));
                        }
                    }
                });
        });
    }
}

fn row(ui: &mut egui::Ui, server: &Server, status: &str) {
    let p = appearance::palette(ui);
    let failed = server.status == Status::Failed;
    let ink = match server.status {
        Status::Connected | Status::Used => p.status_success,
        Status::NeedsSignIn => p.status_warning,
        Status::Failed => p.destructive,
        _ => p.muted_foreground.gamma_multiply(0.4),
    };
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(12.0, 20.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.5, ink);
        let name = RichText::new(&server.name).size(12.5).strong();
        let half = ui.available_width() / 2.0;
        ui.scope(|ui| {
            ui.set_max_width(half);
            ui.add(Label::new(name).truncate());
        });
        let ink = if failed {
            p.destructive
        } else {
            p.muted_foreground
        };
        ui.add(Label::new(RichText::new(status).size(12.5).color(ink)).truncate());
    });
}

#[cfg(test)]
mod tests;
