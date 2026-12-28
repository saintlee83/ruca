use clap::Subcommand;
use ruca_workspace::{
    Store,
    accounts::{References, Service},
};
use std::{io, path::PathBuf};

#[derive(clap::Args)]
pub struct SetAccount {
    service: Service,
    name: String,
    #[arg(
        long,
        required_unless_present = "github_login",
        conflicts_with = "github_login"
    )]
    token_env: Option<String>,
    /// Use this exact login from GitHub CLI's credential store: for a project or, on github.com, for all.
    #[arg(long, requires = "gh")]
    github_login: Option<String>,
    /// Absolute path of the installed GitHub CLI whose executable is approved.
    #[arg(long, requires = "github_login")]
    gh: Option<PathBuf>,
    /// Bind GitHub checks to this HTTPS instance (host or host:port).
    #[arg(long)]
    github_host: Option<String>,
    /// Exact HTTPS storage host allowed to serve signed Enterprise Actions logs.
    #[arg(long)]
    github_log_host: Option<String>,
    /// Bind this GitLab token to an HTTPS host (optionally host:port).
    #[arg(long)]
    gitlab_host: Option<String>,
    #[arg(long)]
    site_env: Option<String>,
    #[arg(long)]
    email_env: Option<String>,
    #[arg(long)]
    cloud_id_env: Option<String>,
    /// Jira Server/Data Center HTTPS base URL for this personal access token, including the context path.
    #[arg(long)]
    jira_server: Option<String>,
    /// Use an Azure DevOps OAuth bearer token instead of a PAT.
    #[arg(long)]
    azure_bearer: bool,
}

#[derive(Subcommand)]
pub enum Action {
    /// Save or replace the names of the variables holding this account's credentials.
    Set(Box<SetAccount>),
    /// Show account names, selections and variable references.
    List { service: Option<Service> },
    /// Select an account for this provider or restore its standard environment.
    Select {
        service: Service,
        #[arg(conflicts_with_all=["default","all"], required_unless_present_any=["default","all"])]
        name: Option<String>,
        #[arg(long)]
        default: bool,
        /// Select the aggregate view for all named Linear accounts, keeping the active account.
        #[arg(long, conflicts_with_all=["default","repo"])]
        all: bool,
        /// Bind a registered Git project's primary path. With --default, inherit the profile selection.
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Remove an unselected account from this profile.
    Remove { service: Service, name: String },
}
pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    match action {
        Action::Set(options) => {
            let SetAccount {
                service,
                name,
                token_env,
                github_login,
                gh,
                github_host,
                github_log_host,
                gitlab_host,
                site_env,
                email_env,
                cloud_id_env,
                azure_bearer,
                jira_server,
            } = *options;
            let github_login = github_login
                .zip(gh)
                .map(|(user, program)| {
                    ruca_workspace::accounts::GhLogin::new(
                        github_host.as_deref().unwrap_or("github.com"),
                        &user,
                        &program,
                    )
                })
                .transpose()?;
            let github_host = github_login
                .as_ref()
                .map(|l| l.host.clone())
                .or(github_host);
            store.set_account(
                service,
                &name,
                References {
                    token_env: token_env.unwrap_or_default(),
                    github_login,
                    github_host,
                    github_log_host,
                    gitlab_host,
                    site_env,
                    email_env,
                    cloud_id_env,
                    azure_bearer,
                    jira_server,
                },
            )?;
            super::print(json, "saved", &name, [&name])
        }
        Action::Select {
            service,
            name,
            default: _,
            all,
            repo,
        } => {
            if all {
                if service != Service::Linear {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--all selects Linear workspaces",
                    ));
                }
                store.select_linear_workspaces(None, None)?;
                return super::print(json, "selected", &"all", ["all Linear workspaces"]);
            }
            store.select_account_for(service, name.as_deref(), repo.as_deref())?;
            super::print(
                json,
                "selected",
                &name,
                [name.as_deref().unwrap_or(if repo.is_some() {
                    "inherit profile selection"
                } else {
                    "default environment"
                })],
            )
        }
        Action::Remove { service, name } => {
            store.remove_account(service, &name)?;
            super::print(json, "removed", &name, [&name])
        }
        Action::List { service } => {
            let mut accounts = store.accounts()?;
            accounts.retain(|s, _| service.is_none_or(|selected| selected == *s));
            let data = serde_json::to_string_pretty(&accounts)?;
            super::print(json, "accounts", &accounts, [data])
        }
    }
}
