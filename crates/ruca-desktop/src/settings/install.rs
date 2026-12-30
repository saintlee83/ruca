//! Installation is a separate, explicit action. A project, model output or
//! application link cannot supply an executable, package name, or argument.
use crate::{Desktop, controls, egui, job::Job, toast};
use ruca_sessions::chat::Provider;
use std::{io, process::Stdio};

#[derive(Clone, Copy, Default)]
struct Request {
    agent: &'static str,
    update: bool,
}

#[derive(Default)]
pub(crate) struct Installer {
    review: Option<Request>,
    work: Option<(Request, Job<()>)>,
    result: Option<(Request, String)>,
}

fn package(agent: &str) -> Option<&'static str> {
    Some(match agent {
        "codex" => "@openai/codex",
        "claude" => "@anthropic-ai/claude-code",
        "copilot" => "@github/copilot",
        "gemini" => "@google/gemini-cli",
        "opencode" => "opencode-ai",
        "aug" => "@augmentcode/auggie",
        "codebuddy" => "@tencent-ai/codebuddy-code",
        "cline" => "cline",
        "dsh" => "@deepseek-ai/dsh",
        _ => return None,
    })
}

fn program(request: Request, store: &ruca_workspace::Store) -> io::Result<()> {
    let name = package(request.agent)
        .ok_or_else(|| io::Error::other("Use the agent's installation page."))?;
    let mut installer = ruca_workspace::accounts::gh_sign_in::npm_installer(store)?;
    // A repository may have its own npm configuration, tool versions and scripts.
    let cwd = tempfile::tempdir()?;
    // npm also loads per-user and per-installation overrides, including credentials and
    // registries for individual scopes. The reviewed registry is the only one requested.
    let user = cwd.path().join("user.npmrc");
    let global = cwd.path().join("global.npmrc");
    std::fs::write(&user, [])?;
    std::fs::write(&global, [])?;
    installer
        .env("NPM_CONFIG_USERCONFIG", user)
        .env("NPM_CONFIG_GLOBALCONFIG", global)
        .current_dir(cwd.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "install",
            "--global",
            "--registry=https://registry.npmjs.org",
            "--no-fund",
            "--no-audit",
            "--",
        ])
        .arg(format!("{name}@latest"));
    let status = installer.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "npm stopped with {status}. Check your Node.js version and global npm permissions, or follow the agent’s installation guide."
        )))
    }
}

pub(crate) fn button(ui: &mut egui::Ui, agent: &'static str, update: bool) {
    if update && package(agent).is_none() {
        return;
    }
    let verb = if update { "Update" } else { "Install" };
    let button = ui.small_button(format!("{verb}…"));
    controls::name(&button, &format!("{verb} {agent}"));
    if button.clicked() {
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new("agent-setup-request"),
                Request { agent, update },
            )
        });
    }
}

pub(crate) fn chat_button(ui: &mut egui::Ui, provider: Provider, update: bool) {
    let id = match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::OpenCode => "opencode",
        Provider::Copilot => "copilot",
        Provider::Gemini => "gemini",
        Provider::Unsupported => return,
    };
    button(ui, id, update);
}

impl Desktop {
    pub(crate) fn install_frame(&mut self, ctx: &egui::Context) {
        let request =
            ctx.data_mut(|d| d.remove_temp::<Request>(egui::Id::new("agent-setup-request")));
        if let Some(request) = request {
            if self.installer.work.is_some() {
                toast::info(ctx, "An agent installation is already in progress.");
            } else {
                self.installer.review = Some(request);
            }
        }
        if let Some((request, work)) = &self.installer.work
            && let Some(result) = work.poll()
        {
            let request = *request;
            self.installer.work = None;
            match result {
                Ok(()) => {
                    self.find_agents();
                    let line = format!(
                        "Installed {} with npm. New sessions use the newly detected version.",
                        request.agent
                    );
                    toast::info(ctx, line);
                }
                Err(e) => self.installer.result = Some((request, e.to_string())),
            }
        }
        let result = self.installer.result.as_ref();
        let Some(request) = self.installer.review.or_else(|| result.map(|r| r.0)) else {
            return;
        };
        let agent = request.agent;
        let verb = if request.update { "Update" } else { "Install" };
        let package = package(agent);
        let mut proceed = false;
        let mut cancel = false;
        let modal=egui::Modal::new("agent-install-review".into()).frame(controls::dialog_frame(ctx)).show(ctx,|ui|{
            controls::dialog_width(ui,480.);
            ui.heading(format!("{verb} {agent}?"));
            if let Some((_,why))=result {
                ui.colored_label(crate::theme::palette(ctx).destructive,why);
            }
            if let Some(name)=package{
                ui.label("This installs the latest public npm release for all your projects. The package and its dependencies may run installation scripts with your user permissions.");
                ui.monospace(format!("npm install --global --registry=https://registry.npmjs.org --no-fund --no-audit -- {name}@latest"));
                if request.update {
                    ui.weak("This updates an npm installation. For another installation method, use its own updater to avoid having two copies.");
                }
            } else {
                ui.label("Use the provider’s installation instructions, then select Refresh in Settings → Agents. Ruca will not run an installer for this provider.");
            }
            ui.horizontal_wrapped(|ui|{
                cancel=controls::ghost_button(ui,true,"Cancel").clicked();
                if let Some((_,url))=super::agent_docs::PAGES.iter().find(|(id,_)|*id==agent) &&
                    ui.button("Installation guide").clicked(){
                    ctx.open_url(egui::OpenUrl::new_tab(*url));
                    cancel=true;
                }
                if package.is_some(){
                    proceed=controls::primary_button(ui,true,&format!("{verb} with npm")).clicked();
                }
            });
        });
        if proceed || cancel || modal.should_close() {
            self.installer.review = None;
            self.installer.result = None;
        }
        if proceed && !cancel {
            let store = self.store.clone();
            self.installer.work =
                Some((request, Job::start(ctx, move || program(request, &store))));
            toast::info(ctx, format!("Installing {agent}…"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn the_package_is_fixed_and_cancel_does_not_start_anything() -> io::Result<()> {
        assert_eq!(package("codex"), Some("@openai/codex"));
        assert!(package("codex --other").is_none());
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        h.state_mut().installer.review = Some(Request {
            agent: "claude",
            update: false,
        });
        h.run_steps(4);
        h.get_by_label("Install claude?");
        h.get_by_label_contains("@anthropic-ai/claude-code@latest");
        h.get_by_label("Cancel").click();
        h.run_steps(4);
        assert!(h.state().installer.review.is_none() && h.state().installer.work.is_none());
        Ok(())
    }
}
