//! Installation is a separate, explicit action. A project, model output or
//! application link cannot supply an executable, package name, or argument.
use crate::{Desktop, controls, egui, job::Job, toast};
use ruca_sessions::chat::Provider;
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

#[derive(Clone, Copy, Default)]
struct Request {
    agent: &'static str,
    update: bool,
}

#[derive(Default)]
pub(crate) struct Installer {
    review: Option<Request>,
    inspecting: Option<Job<Plan>>,
    plan: Option<Plan>,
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

/// Re-resolve before launch. The executable name can stay the same while
/// a version manager retargets a link or replaces a wrapper in place.
#[derive(Debug, PartialEq, Eq)]
struct Program {
    path: PathBuf,
    resolved: PathBuf,
    modified: SystemTime,
    size: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Program {
    fn inspect(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let resolved = path.canonicalize()?;
        let meta = resolved.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other(
                "The npm installation program is unavailable.",
            ));
        }
        Ok(Self {
            path: path.to_owned(),
            resolved,
            modified: meta.modified()?,
            size: meta.len(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Plan {
    executable: Program,
    /// Windows invokes Node with npm-cli.js. Unix executes npm by its own name.
    script: Option<Program>,
    /// On Unix the command is npm, and the runtime lives on the selected PATH.
    runtime: Option<Program>,
    search: OsString,
    arguments: Vec<String>,
}

impl Plan {
    fn discover(request: Request, store: &ruca_workspace::Store) -> io::Result<(Self, Command)> {
        let (cmd, node) = ruca_workspace::accounts::gh_sign_in::npm_installer(store)?;
        Self::for_command(request, cmd, &node)
    }

    fn for_command(request: Request, mut cmd: Command, node: &Path) -> io::Result<(Self, Command)> {
        let name = package(request.agent)
            .ok_or_else(|| io::Error::other("Use the agent's installation page."))?;
        let executable = Program::inspect(Path::new(cmd.get_program()))?;
        let runtime = (node != executable.path)
            .then(|| Program::inspect(node))
            .transpose()?;
        let mut prefix = cmd.get_args();
        let script = prefix
            .next()
            .map(|script| Program::inspect(Path::new(script)))
            .transpose()?;
        if prefix.next().is_some() || script.is_some() == runtime.is_some() {
            return Err(io::Error::other(
                "Unexpected npm invocation. Check the Node.js installation.",
            ));
        }
        let search = cmd
            .get_envs()
            .find(|(key, _)| *key == "PATH")
            .and_then(|(_, value)| value)
            .ok_or_else(|| io::Error::other("Missing the checked npm search path."))?
            .to_owned();
        let arguments = vec![
            "install".to_owned(),
            "--global".to_owned(),
            "--registry=https://registry.npmjs.org".to_owned(),
            "--no-fund".to_owned(),
            "--no-audit".to_owned(),
            "--".to_owned(),
            format!("{name}@latest"),
        ];
        cmd.args(&arguments);
        Ok((
            Self {
                executable,
                script,
                runtime,
                search,
                arguments,
            },
            cmd,
        ))
    }

    fn display(&self) -> String {
        let mut command = format!("{:?}", self.executable.path);
        if let Some(script) = &self.script {
            command.push_str(&format!(" {:?}", script.path));
        }
        format!("{command} {}", self.arguments.join(" "))
    }

    fn checked(&self, (next, command): (Self, Command)) -> io::Result<Command> {
        if self != &next {
            return Err(io::Error::other(
                "Node.js, npm or the search path changed. Check again and review the command.",
            ));
        }
        Ok(command)
    }
}

impl Installer {
    fn prepare(&mut self, ctx: &egui::Context, store: &ruca_workspace::Store, request: Request) {
        self.plan = None;
        self.result = None;
        self.review = Some(request);
        self.inspecting = package(request.agent).map(|_| {
            let store = store.clone();
            Job::start(ctx, move || {
                Plan::discover(request, &store).map(|(plan, _)| plan)
            })
        });
    }
}

fn program(request: Request, store: &ruca_workspace::Store, approved: Plan) -> io::Result<()> {
    // A repository may have its own npm configuration, tool versions and scripts.
    let cwd = ruca_workspace::accounts::gh_sign_in::npm_directory(store, &std::env::temp_dir())?;
    // npm also loads per-user and per-installation overrides, including credentials and
    // registries for individual scopes. The reviewed registry is the only one requested.
    let user = cwd.path().join("user.npmrc");
    let global = cwd.path().join("global.npmrc");
    std::fs::write(&user, [])?;
    std::fs::write(&global, [])?;
    let mut installer = approved.checked(Plan::discover(request, store)?)?;
    installer
        .env("NPM_CONFIG_USERCONFIG", user)
        .env("NPM_CONFIG_GLOBALCONFIG", global)
        .current_dir(cwd.path())
        .env("TMPDIR", cwd.path())
        .env("TMP", cwd.path())
        .env("TEMP", cwd.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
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
                self.installer.prepare(ctx, &self.store, request);
            }
        }
        if let Some(result) = self.installer.inspecting.as_ref().and_then(Job::poll) {
            self.installer.inspecting = None;
            if let Some(request) = self.installer.review {
                match result {
                    Ok(plan) => self.installer.plan = Some(plan),
                    Err(error) => self.installer.result = Some((request, error.to_string())),
                }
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
        let mut retry = false;
        let modal = egui::Modal::new("agent-install-review".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 480.);
                ui.heading(format!("{verb} {agent}?"));
                if let Some((_, why)) = result {
                    ui.colored_label(crate::theme::palette(ctx).destructive, why);
                }
                if let Some(name) = package {
                    ui.label(
                        "This installs the latest public npm release for all your projects. \
                         The package and its dependencies may run installation scripts with your user permissions.",
                    );
                    if let Some(plan) = &self.installer.plan {
                        let command = egui::RichText::new(plan.display()).monospace();
                        ui.add(egui::Label::new(command).wrap());
                        if let Some(node) = &plan.runtime {
                            let path = format!("Node.js on PATH · {:?}", node.path);
                            ui.add(egui::Label::new(path).wrap());
                            if node.path != node.resolved {
                                ui.add(egui::Label::new(format!("Resolves to {:?}",node.resolved)).wrap());
                            }
                        }
                        ui.weak(
                            "Ruca runs this command outside your projects with empty user and global npm configuration files.",
                        );
                    } else {
                        ui.monospace(format!("{name}@latest"));
                        if self.installer.inspecting.is_some() {
                            ui.weak("Checking the npm installation…");
                        }
                    }
                    if request.update {
                        ui.weak(
                            "This updates an npm installation. For another installation method, \
                             use its own updater to avoid having two copies.",
                        );
                    }
                } else {
                    ui.label(
                        "Use the provider’s installation instructions, then select Refresh in Settings → Agents. \
                         Ruca will not run an installer for this provider.",
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                    if let Some((_, url)) = super::agent_docs::PAGES.iter().find(|(id, _)| *id == agent)
                        && ui.button("Installation guide").clicked()
                    {
                        ctx.open_url(egui::OpenUrl::new_tab(*url));
                        cancel = true;
                    }
                    if package.is_some() {
                        if result.is_some() {
                            retry = ui.button("Check again").clicked();
                        } else {
                            let checked = self.installer.plan.is_some();
                            proceed = controls::primary_button(ui, checked, &format!("{verb} with npm")).clicked();
                        }
                    }
                });
            });
        if cancel || modal.should_close() {
            self.installer.review = None;
            self.installer.inspecting = None;
            self.installer.plan = None;
            self.installer.result = None;
        } else if retry {
            self.installer.prepare(ctx, &self.store, request);
        } else if proceed && let Some(approved) = self.installer.plan.take() {
            self.installer.review = None;
            self.installer.result = None;
            let store = self.store.clone();
            self.installer.work = Some((
                request,
                Job::start(ctx, move || program(request, &store, approved)),
            ));
            toast::info(ctx, format!("Installing {agent}…"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn npm_review_uses_the_real_program_and_rejects_a_change_before_launch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let npm = root.path().join("npm wrapper");
        let node = root.path().join("node.exe");
        let script = root.path().join("npm-cli.js");
        for file in [&npm, &node, &script] {
            std::fs::write(file, b"test")?;
        }
        let request = Request {
            agent: "codex",
            update: false,
        };
        let make = |exe: &Path, js: Option<&Path>, path: &Path| {
            let mut cmd = Command::new(exe);
            cmd.env_clear().env("PATH", path).args(js);
            Plan::for_command(request, cmd, &node)
        };
        let (unix, cmd) = make(&npm, None, root.path())?;
        assert_eq!(cmd.get_program(), npm.as_os_str());
        assert_eq!(cmd.get_args().next(), Some(std::ffi::OsStr::new("install")));
        assert_eq!(
            unix.display(),
            format!(
                "{npm:?} install --global --registry=https://registry.npmjs.org --no-fund --no-audit -- @openai/codex@latest"
            )
        );
        let (windows, cmd) = make(&node, Some(&script), root.path())?;
        assert_eq!(cmd.get_args().next(), Some(script.as_os_str()));
        assert_eq!(
            windows.display(),
            format!("{node:?} {script:?} {}", unix.arguments.join(" "))
        );
        assert!(
            windows
                .checked(make(&node, Some(&script), root.path())?)
                .is_ok()
        );
        assert!(
            unix.checked(make(&npm, None, &root.path().join("another"))?)
                .is_err()
        );
        assert!(
            unix.checked(make(&node, Some(&script), root.path())?)
                .is_err()
        );
        std::fs::write(&npm, "replacement")?;
        std::fs::write(&script, "replacement")?;
        assert!(unix.checked(make(&npm, None, root.path())?).is_err());
        assert!(
            windows
                .checked(make(&node, Some(&script), root.path())?)
                .is_err()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn npm_review_rejects_a_retargeted_node_link_with_an_unchanged_wrapper() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let npm = root.path().join("npm");
        let node = root.path().join("node");
        let first = root.path().join("v1");
        let second = root.path().join("v2");
        for file in [&npm, &first, &second] {
            std::fs::write(file, b"placeholder")?;
        }
        symlink(&first, &node)?;
        let discover = || {
            let mut cmd = Command::new(&npm);
            cmd.env_clear().env("PATH", root.path());
            Plan::for_command(
                Request {
                    agent: "codex",
                    update: false,
                },
                cmd,
                &node,
            )
        };
        let (approved, _) = discover()?;
        assert_eq!(
            approved.runtime.as_ref().unwrap().resolved,
            first.canonicalize()?
        );
        std::fs::remove_file(&node)?;
        symlink(&second, &node)?;
        assert!(approved.checked(discover()?).is_err());
        Ok(())
    }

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
