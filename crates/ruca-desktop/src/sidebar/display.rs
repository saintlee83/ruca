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

impl Desktop {
    /// Orca's one-time note about the cards, for a new profile once an agent ran and there are
    /// two cards to tell apart. It sits above the list and leaves the keyboard alone, so it
    /// never covers a field or takes what is typed.
    pub(super) fn cards_intro(&mut self, ui: &mut Ui) {
        // A look already picked elsewhere answers it.
        if self.settings.compact_cards || self.settings.cards != Display::default() {
            self.settings.cards_introduced = true;
            self.cards_intro = false;
        }
        if !self.settings.cards_introduced
            && self.onboarding.is_none()
            && self
                .projects
                .iter()
                .map(|p| self.listed(p).0.len())
                .sum::<usize>()
                >= 2
            && (self.unopened_agents().next().is_some()
                || self.benches.keys().any(|w| !self.card_agents(w).is_empty()))
        {
            self.settings.cards_introduced = true;
            self.cards_intro = true;
        }
        if !self.cards_intro {
            return;
        }
        let p = theme::palette(ui.ctx());
        let note = Frame::new()
            .corner_radius(7)
            .fill(p.wash(0.04))
            .inner_margin(8)
            .outer_margin(Margin::symmetric(8, 4));
        note.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            ui.horizontal(|ui| {
                ui.set_height(22.);
                let title = RichText::new("Customize your cards").size(12.5).strong();
                ui.add(Label::new(title));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::small_icon_button(ui, Icon::Close, "Not now").clicked() {
                        self.cards_intro = false;
                    }
                });
            });
            let text = "Lead with the workspace name or with its pull request. Change it any time in Workspace options.";
            ui.add(Label::new(RichText::new(text).size(12.).color(p.muted_foreground)).wrap());
            ui.horizontal_wrapped(|ui| {
                for (style, label) in STYLES {
                    let picked = ui.selectable_label(self.settings.cards.style == style, label);
                    if picked.clicked() {
                        self.settings.cards.style = style;
                        self.cards_intro = false;
                    }
                }
            });
        });
    }
}

const STYLES: [(Style, &str); 2] = [(Style::Minimal, "Minimal"), (Style::Review, "PR focused")];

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

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    const TITLE: &str = "Customize your cards";

    /// Two projects, and with `agent` a pane that names one in the project not open.
    fn window(root: &Path, agent: bool) -> std::io::Result<Harness<'static, Desktop>> {
        let store = ruca_workspace::Store::new(root.join("state"));
        for name in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join(name))?;
            store.add(&root.join(name))?;
        }
        crate::tests::save_tool_tabs(&store)?;
        let app = Desktop::new(store)?;
        let mut h = Harness::builder()
            .with_size(vec2(1280., 800.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        // The other project's folder is listed off the UI thread.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let listed = |app: &Desktop| app.projects.iter().all(|p| !app.listed(p).0.is_empty());
        while !listed(h.state()) {
            assert!(std::time::Instant::now() < until, "no workspaces listed");
            h.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if agent {
            let app = h.state_mut();
            let open = app.workspace.clone();
            let other = app.projects.iter().find(|p| Some(&p.path) != open.as_ref());
            let path = other.unwrap().path.clone();
            assert!(app.sessions.start(&path, &[], &path).is_err());
            let id = app.sessions.list()?[0].id;
            let mut pane = crate::Terminal::attach(app.sessions.open(id)?)?;
            pane.title = "codex".into();
            pane.ended = false;
            pane.defer_focus();
            let tab = Tab::Terminal(crate::split::Split::Leaf(pane));
            app.benches
                .insert(path, crate::tabs::Tabs::new(vec![tab], 0));
            // The next look at the sessions finds that this one never started.
            app.polled_at = std::time::Instant::now();
        }
        h.run_steps(3);
        Ok(h)
    }

    #[test]
    fn a_new_profile_is_asked_once_for_its_card_style() -> std::io::Result<()> {
        for (answer, style) in [("PR focused", Style::Review), ("Not now", Style::Minimal)] {
            let root = tempfile::tempdir()?;
            // Nothing to customize before an agent ran.
            let mut h = window(root.path(), false)?;
            assert!(h.query_by_label(TITLE).is_none() && !h.state().settings.cards_introduced);
            drop(h);
            h = window(root.path(), true)?;
            // It takes a few lines above the list, not the list's place.
            let top = h.get_by_label(TITLE).rect().top();
            assert!(h.get_by_label("PR focused").rect().bottom() - top < 120.);
            h.get_by_label(answer).click();
            h.run_steps(3);
            assert!(h.query_by_label(TITLE).is_none());
            assert_eq!(h.state().settings.cards.style, style);
            assert!(h.state().settings.cards_introduced);
        }
        Ok(())
    }

    #[test]
    fn a_profile_with_a_card_look_is_not_asked() -> std::io::Result<()> {
        // One saved before the note existed.
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert!(old.cards_introduced && !Settings::default().cards_introduced);
        let root = tempfile::tempdir()?;
        let mut h = window(root.path(), true)?;
        let app = h.state_mut();
        app.cards_intro = false;
        app.settings.cards_introduced = false;
        app.settings.cards.style = Style::Review;
        h.run_steps(3);
        assert!(h.query_by_label(TITLE).is_none() && h.state().settings.cards_introduced);
        Ok(())
    }
}
