use clap::Subcommand;
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        runs::{Plan, Runs},
    },
};
use std::{env, io, path::Path};
#[derive(Clone)]
pub enum RunRef {
    Id(Uuid),
    Current,
}
impl std::str::FromStr for RunRef {
    type Err = uuid::Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == "current" {
            Ok(Self::Current)
        } else {
            value.parse().map(Self::Id)
        }
    }
}
impl RunRef {
    fn resolve(self, runs: &Runs<'_>) -> io::Result<Uuid> {
        match self {
            Self::Id(v) => Ok(v),
            Self::Current => runs
                .current()?
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "This workspace has no current run")
                })?
                .id
                .parse()
                .map_err(io::Error::other),
        }
    }
}
#[derive(Subcommand)]
pub enum RunCommand {
    /// Create and select a new local run for this workspace.
    Create {
        #[arg(long)]
        objective: String,
        #[arg(long)]
        id: Option<Uuid>,
    },
    /// Page through this workspace's runs.
    List {
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    Current,
    /// Switch the workspace's current run.
    #[command(visible_alias = "switch")]
    Use {
        id: Uuid,
    },
    Show {
        id: RunRef,
    },
    /// Stop new admission and stop only this run's active workers.
    Stop {
        id: RunRef,
    },
    /// Add a named saved bot task. Each dependency must already belong to this run.
    TaskAdd {
        run: RunRef,
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        saved: String,
        #[arg(long)]
        id: Option<Uuid>,
        #[arg(long)]
        parent: Option<Uuid>,
        #[arg(long)]
        requires: Vec<Uuid>,
    },
    /// Page through tasks and their dependency or worker states.
    Tasks {
        run: RunRef,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Start a ready task once. A repeat reads the same worker.
    Start {
        run: RunRef,
        task: Uuid,
        #[arg(long)]
        wait: bool,
    },
    /// Page through the actual workers reserved for this run.
    Workers {
        run: RunRef,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Read one worker's exact local session, input and retained response.
    Worker {
        run: RunRef,
        task: Uuid,
    },
    /// Read this dispatch's launch instructions without starting a turn.
    Brief {
        run: RunRef,
        dispatch: Uuid,
    },
    /// Locate the chat for dispatch:TASK, chat:CHAT or session:SESSION in one run.
    PartyLocation {
        run: RunRef,
        address: String,
    },
    /// Stop only the selected task's worker.
    WorkerStop {
        run: RunRef,
        task: Uuid,
    },
    /// Read a structured worker's protection and auto-close deadline.
    WorkerAutoClose {
        session_id: Uuid,
    },
    /// Protect this worker from stop and release, or allow auto-close again.
    WorkerKeepOpen {
        session_id: Uuid,
        #[arg(long, action = clap::ArgAction::Set, required = true)]
        keep: bool,
    },
    /// Suspend automatic cleanup. An explicit release is still possible after completion.
    WorkerRetain {
        run: RunRef,
        dispatch: Uuid,
    },
    /// Remove a finished worker from the dock while preserving its transcript.
    WorkerRelease {
        run: RunRef,
        dispatch: Uuid,
    },
    /// Abandon a dispatch without signaling its process or satisfying dependencies.
    WorkerAbandon {
        run: RunRef,
        dispatch: Uuid,
    },
}
pub fn run(chats: &Chats, cwd: &Path, cmd: RunCommand) -> io::Result<()> {
    let runs = chats.runs(cwd)?;
    match cmd {
        RunCommand::Create { objective, id } => println!(
            "{}",
            serde_json::to_string_pretty(
                &runs.create(id.unwrap_or_else(Uuid::new_v4), &objective)?
            )?
        ),
        RunCommand::List { before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.list(before, limit)?)?
        ),
        RunCommand::Current => println!("{}", serde_json::to_string_pretty(&runs.current()?)?),
        RunCommand::Use { id } => println!("{}", serde_json::to_string_pretty(&runs.use_run(id)?)?),
        RunCommand::Show { id } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.show(id.resolve(&runs)?)?)?
        ),
        RunCommand::Stop { id } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.stop(id.resolve(&runs)?)?)?
        ),
        RunCommand::TaskAdd {
            run,
            bot,
            saved,
            id,
            parent,
            requires,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.add_task(
                run.resolve(&runs)?,
                Plan {
                    id: id.unwrap_or_else(Uuid::new_v4),
                    bot,
                    saved,
                    parent,
                    requires
                }
            )?)?
        ),
        RunCommand::Tasks { run, before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.tasks(
                run.resolve(&runs)?,
                before,
                limit,
                false
            )?)?
        ),
        RunCommand::Workers { run, before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.tasks(run.resolve(&runs)?, before, limit, true)?)?
        ),
        RunCommand::Worker { run, task } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.worker(run.resolve(&runs)?, task)?)?
        ),
        RunCommand::Brief { run, dispatch } => {
            println!(
                "{:#}",
                runs.dispatch_snapshot(run.resolve(&runs)?, dispatch)?.1
            )
        }
        RunCommand::PartyLocation { run, address } => {
            println!("{:#}", runs.party_location(run.resolve(&runs)?, &address)?)
        }
        RunCommand::WorkerStop { run, task } => println!(
            "{}",
            serde_json::to_string_pretty(&runs.stop_worker(run.resolve(&runs)?, task)?)?
        ),
        RunCommand::WorkerAutoClose { session_id } => {
            println!("{:#}", runs.worker_auto_close(session_id)?)
        }
        RunCommand::WorkerKeepOpen { session_id, keep } => {
            println!("{:#}", runs.worker_keep_open(session_id, keep)?)
        }
        RunCommand::WorkerRetain { run, dispatch } => {
            println!("{:#}", runs.worker_retain(run.resolve(&runs)?, dispatch)?)
        }
        RunCommand::WorkerRelease { run, dispatch } => {
            println!("{:#}", runs.worker_release(run.resolve(&runs)?, dispatch)?)
        }
        RunCommand::WorkerAbandon { run, dispatch } => {
            println!("{:#}", runs.worker_abandon(run.resolve(&runs)?, dispatch)?)
        }
        RunCommand::Start { run, task, wait } => {
            let run = run.resolve(&runs)?;
            let mut w = runs.start(run, task, &env::current_exe()?)?;
            // An abandoned dispatch settles independently of the provider.
            while wait && w.task.state == "dispatched" {
                std::thread::sleep(std::time::Duration::from_millis(150));
                w = runs.worker(run, task)?;
            }
            println!("{}", serde_json::to_string_pretty(&w)?);
            if wait && w.task.state != "completed" {
                return Err(io::Error::other("Run worker did not complete"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: RunCommand,
    }

    #[test]
    fn worker_lifecycle_local_arguments() {
        let session = Uuid::new_v4();
        let id = session.to_string();
        let keep = ["run", "worker-keep-open", &id];
        assert!(Cli::try_parse_from(keep).is_err());
        for flag in ["false", "true"] {
            let cmd = Cli::try_parse_from(keep.into_iter().chain(["--keep", flag]))
                .unwrap()
                .command;
            assert!(
                matches!(cmd, RunCommand::WorkerKeepOpen{session_id,keep} if session_id == session && keep==(flag=="true"))
            );
        }
        let query = Cli::try_parse_from(["run", "worker-auto-close", &id])
            .unwrap()
            .command;
        assert!(matches!(query,RunCommand::WorkerAutoClose{session_id} if session_id==session));
        for action in ["worker-retain", "worker-release", "worker-abandon"] {
            assert!(Cli::try_parse_from(["run", action, "current", &id]).is_ok());
            assert!(Cli::try_parse_from(["run", action, "current"]).is_err());
        }
    }
}
