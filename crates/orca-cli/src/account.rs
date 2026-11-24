use clap::Subcommand;
use orca_workspace::{
    Store,
    accounts::{References, Service},
};
use std::{io, path::PathBuf};

#[derive(Subcommand)]
pub enum Action {
    /// Save or replace the names of the variables holding this account's credentials.
    Set {
        service: Service,
        name: String,
        #[arg(long)]
        token_env: String,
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
    },
    /// Show account names, selections and variable references.
    List { service: Option<Service> },
    /// Select an account for this provider or restore its standard environment.
    Select {
        service: Service,
        #[arg(conflicts_with = "default", required_unless_present = "default")]
        name: Option<String>,
        #[arg(long)]
        default: bool,
        /// Bind a registered Git project's primary path. With --default, inherit the profile selection.
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Remove an unselected account from this profile.
    Remove { service: Service, name: String },
}
pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    match action {
        Action::Set {
            service,
            name,
            token_env,
            github_host,
            github_log_host,
            gitlab_host,
            site_env,
            email_env,
            cloud_id_env,
        } => {
            store.set_account(
                service,
                &name,
                References {
                    token_env,
                    github_host,
                    github_log_host,
                    gitlab_host,
                    site_env,
                    email_env,
                    cloud_id_env,
                },
            )?;
            super::print(json, "saved", &name, [&name])
        }
        Action::Select {
            service,
            name,
            default: _,
            repo,
        } => {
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
