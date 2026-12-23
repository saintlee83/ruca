//! Card presentation is independent of list order and workspace metadata.
use super::*;
use crate::state::Settings;
use ruca_workspace::references::Reference;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Style {
    Review,
    #[default]
    #[serde(other)]
    Minimal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentRows {
    Compact,
    Full,
    #[default]
    #[serde(other)]
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Display {
    pub style: Style,
    pub agents: AgentRows,
    pub dim_read: bool,
    pub repeat_pinned: bool,
    pub detail: bool,
    pub summary: bool,
    pub notes: bool,
    pub ports: bool,
    pub pulls: bool,
    pub issues: bool,
    pub activity: bool,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            style: Style::Minimal,
            agents: AgentRows::Auto,
            dim_read: true,
            repeat_pinned: false,
            detail: true,
            summary: false,
            notes: true,
            ports: true,
            pulls: true,
            issues: true,
            activity: true,
        }
    }
}

impl Display {
    pub(super) fn compact_agents(self, compact: bool) -> bool {
        match self.agents {
            AgentRows::Auto => compact,
            AgentRows::Compact => true,
            AgentRows::Full => false,
        }
    }
}

/// A checkbox in a menu, a switch row on the settings page.
pub(crate) type Toggle = fn(&mut Ui, &mut bool, &str) -> Response;

pub(crate) fn controls_for_cards(ui: &mut Ui, s: &mut Settings, multiple: bool, menu: bool) {
    let p = theme::palette(ui.ctx());
    let heading = |ui: &mut Ui, name: &str| {
        ui.label(RichText::new(name).size(12.).color(p.muted_foreground));
    };
    if menu {
        heading(ui, "Card layout");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.compact_cards, false, "Detailed");
            ui.selectable_value(&mut s.compact_cards, true, "Compact");
        });
    }
    let styles = |ui: &mut Ui| {
        ui.selectable_value(&mut s.cards.style, Style::Minimal, "Minimal");
        ui.selectable_value(&mut s.cards.style, Style::Review, "PR focused")
            .on_hover_text("Lead with the pull request title. Keep the workspace name below it.");
    };
    let toggle: Toggle = if menu {
        heading(ui, "Card style");
        ui.horizontal(styles);
        |ui, on, label| ui.checkbox(on, label)
    } else {
        crate::settings::row(ui, "Card style", "", styles);
        controls::switch_row
    };
    toggle(ui, &mut s.cards.dim_read, "Dim read workspaces");
    toggle(
        ui,
        &mut s.cards.repeat_pinned,
        "Keep pinned workspaces in their groups",
    );
    project_badges::options(ui, s, multiple, toggle);
    if menu {
        ui.separator();
    }
    if !s.compact_cards {
        toggle(ui, &mut s.cards.detail, "Branch or folder");
        toggle(ui, &mut s.cards.notes, "Notes and status");
        toggle(ui, &mut s.cards.summary, "Activity summary");
        toggle(ui, &mut s.cards.issues, "Linked issues");
    }
    toggle(ui, &mut s.cards.pulls, "Pull requests and checks");
    toggle(ui, &mut s.cards.ports, "Live ports");
    toggle(ui, &mut s.cards.activity, "Agent activity");
    if s.cards.activity {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.cards.agents, AgentRows::Auto, "Auto");
            ui.selectable_value(&mut s.cards.agents, AgentRows::Compact, "Compact");
            ui.selectable_value(&mut s.cards.agents, AgentRows::Full, "Full list");
        });
    }
}

pub(crate) fn link_label(link: &Reference) -> String {
    if let Some(id) = &link.identifier {
        return id.clone();
    }
    let provider = match (link.provider.as_str(), link.kind.as_str()) {
        ("github", "pr") => "PR",
        ("github", _) => "GitHub",
        ("gitlab", "mr") => "MR",
        ("gitlab", _) => "GitLab",
        (_, _) => &link.provider,
    };
    format!("{provider} #{}", link.number)
}

pub(super) fn activity(card: &Card) -> Option<String> {
    if !card.agents.is_empty() {
        return Some(agents_summary(card.agents.iter().map(|a| a.status)));
    }
    if card.working {
        return Some("Working".into());
    }
    card.last_activity.map(|at| {
        let age = crate::blame::ago((now_ms().saturating_sub(at) / 1000) as i64);
        format!("Active {age}")
    })
}

pub(super) struct Content<'a> {
    pub options: &'a Settings,
    pub project: Option<(&'a str, &'a (String, Color32))>,
    pub project_name: Option<&'a str>,
    pub links: &'a [Reference],
    pub pull: Option<&'a PullRequest>,
    pub checks: Option<crate::checks_panel::Status>,
    pub conflicts: usize,
    pub conflicting_pull: Option<String>,
}

/// Fit linked issues on one line and retain a route to every remaining link.
pub(super) fn links_row(
    ui: &mut Ui,
    card: &Response,
    row: Rect,
    links: &[&Reference],
) -> Option<CardHit> {
    let p = theme::palette(ui.ctx());
    let mut left = row.left();
    let mut action = None;
    for (index, link) in links.iter().enumerate() {
        let label = link_label(link);
        let remaining = links.len() - index;
        let width = controls::truncated(ui, &label, theme::sans(11.5), p.primary, f32::INFINITY)
            .size()
            .x
            + 12.;
        let overflow = remaining > 1 && left + width + 40. > row.right();
        let label = if overflow {
            format!("+{remaining} links")
        } else {
            label
        };
        let width = if overflow { 70. } else { width };
        let rect = Rect::from_min_max(
            pos2(left, row.top()),
            pos2((left + width).min(row.right()), row.bottom()),
        );
        if rect.width() < 16. {
            break;
        }
        let hit = ui.interact(
            rect,
            card.id.with(("workspace-link", index)),
            Sense::click_and_drag(),
        );
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
        let ink = if hit.hovered() {
            p.foreground
        } else {
            p.primary
        };
        ui.painter()
            .rect_filled(rect, 4, p.wash(if hit.hovered() { 0.13 } else { 0.065 }));
        controls::text(
            ui,
            pos2(rect.left() + 6., rect.center().y),
            rect.width() - 12.,
            &label,
            theme::sans(11.5),
            ink,
        );
        if overflow {
            egui::Popup::menu(&hit).show(|ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.)
                    .show(ui, |ui| {
                        for link in &links[index..] {
                            if ui
                                .button(link_label(link))
                                .on_hover_text(&link.url)
                                .clicked()
                            {
                                action = Some(CardHit::Link(link.url.clone()));
                                ui.close();
                            }
                        }
                    });
            });
            break;
        }
        if hit.on_hover_text(&link.url).clicked() {
            action = Some(CardHit::Link(link.url.clone()));
        }
        left = rect.right() + 4.;
    }
    action
}
