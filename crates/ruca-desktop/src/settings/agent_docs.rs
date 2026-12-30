//! The agents Ruca can start and does not find on this computer, with the page of each.
use super::{RichText, Ui, controls, egui, group_with, icons, quiet, theme};
use ruca_terminal::agents::Agent;

pub(super) const TITLE: &str = "Available to install";

/// Orca's `homepageUrl` of each agent, in the order Orca lists them.
pub(super) const PAGES: &[(&str, &str)] = &[
    ("claude", "https://code.claude.com/docs"),
    ("openclaude", "https://openclaude.gitlawb.com/"),
    ("codex", "https://github.com/openai/codex"),
    ("grok", "https://x.ai/cli"),
    (
        "copilot",
        "https://docs.github.com/en/copilot/how-tos/set-up/install-copilot-cli",
    ),
    ("opencode2", "https://opencode.ai/v2/docs/"),
    ("opencode", "https://opencode.ai/docs/cli/"),
    ("mimo-code", "https://mimo.xiaomi.com/coder"),
    ("minimax-code", "https://agent.minimax.io/download"),
    ("ante", "https://github.com/AntigmaLabs/ante-preview"),
    ("trae", "https://docs.trae.cn/cli_get-started-with-trae-cli"),
    ("muse", "https://dev.meta.ai/docs/muse-code"),
    (
        "dsh",
        "https://deepseek-harness.github.io/deepseek-harness/",
    ),
    ("qoder", "https://docs.qoder.com/cli/overview"),
    ("qoder-cn", "https://docs.qoder.cn/cli/overview"),
    ("zcode", "https://zcode.z.ai/en/docs"),
    ("pi", "https://pi.dev"),
    ("omp", "https://omp.sh"),
    (
        "prime-agent",
        "https://github.com/PrimeIntellect-ai/prime-agent",
    ),
    ("gemini", "https://github.com/google-gemini/gemini-cli"),
    (
        "antigravity",
        "https://antigravity.google/docs/getting-started?tab=cli",
    ),
    ("aider", "https://aider.chat/docs/"),
    ("goose", "https://goose-docs.ai/docs/quickstart/"),
    ("amp", "https://ampcode.com/manual#install"),
    ("kilo", "https://kilo.ai/docs/cli"),
    ("kiro", "https://kiro.dev/docs/cli/"),
    ("crush", "https://github.com/charmbracelet/crush"),
    ("aug", "https://docs.augmentcode.com/cli/overview"),
    ("autohand", "https://github.com/autohandai/code-cli"),
    ("cline", "https://docs.cline.bot/cline-cli/overview"),
    ("codebuff", "https://www.codebuff.com/docs/help/quick-start"),
    ("freebuff", "https://freebuff.com/cli"),
    ("command-code", "https://commandcode.ai/docs/quickstart"),
    ("continue", "https://docs.continue.dev/cli/quickstart"),
    ("cursor", "https://cursor.com/cli"),
    (
        "droid",
        "https://docs.factory.ai/cli/getting-started/quickstart",
    ),
    (
        "kimi",
        "https://www.kimi.com/code/docs/en/kimi-code-cli/getting-started.html",
    ),
    ("mistral-vibe", "https://github.com/mistralai/mistral-vibe"),
    ("qwen-code", "https://github.com/QwenLM/qwen-code"),
    (
        "rovo",
        "https://support.atlassian.com/rovo/docs/install-and-run-rovo-dev-cli-on-your-device/",
    ),
    ("hermes", "https://hermes-agent.nousresearch.com/docs/"),
    ("devin", "https://devin.ai/cli"),
    ("openclaw", "https://github.com/openclaw/openclaw"),
    ("codebuddy", "https://www.codebuddy.ai/cli"),
    ("jcode", "https://github.com/1jehuang/jcode"),
    ("reasonix", "https://github.com/esengine/DeepSeek-Reasonix"),
];

/// Orca's Docs: opens the agent's page in the system's browser.
fn button(ui: &mut Ui, id: &str, page: &str) {
    let docs = ui.button("Docs");
    docs.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{id} docs"))
    });
    if docs.on_hover_text(page).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(page));
    }
}

/// An agent's mark, level with the name beside it.
pub(super) fn mark(ui: &mut Ui, id: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let ink = theme::palette(ui.ctx()).foreground;
    icons::paint_agent(ui.painter(), rect, id, ink);
}

pub(super) fn available(ui: &mut Ui, installed: &[Agent]) {
    let missing: Vec<_> = PAGES
        .iter()
        .filter(|(id, _)| !installed.iter().any(|agent| agent.id == *id))
        .collect();
    if missing.is_empty() {
        return;
    }
    group_with(
        ui,
        TITLE,
        |ui| quiet(ui, &format!("{} agents", missing.len())),
        |ui| {
            // Orca's cap on a long list: five rows and half of the sixth, so that it shows
            // there are more.
            egui::ScrollArea::vertical()
                .id_salt("available-agents")
                .max_height(215.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (id, page) in &missing {
                        controls::rule(ui);
                        ui.horizontal(|ui| {
                            mark(ui, id);
                            ui.label(RichText::new(*id).size(14.0));
                            let right = egui::Layout::right_to_left(egui::Align::Center);
                            ui.with_layout(right, |ui| {
                                // Clear of the scroll bar.
                                ui.add_space(12.0);
                                button(ui, id, page);
                                super::install::button(ui, id, false);
                            });
                        });
                    }
                });
        },
    );
}
