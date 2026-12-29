//! Options that `ruca automation` and `ruca-session bot` share.
use super::{Options, Precheck};
use std::io;

#[derive(Default, clap::Args)]
pub struct RunOptions {
    /// Minutes a run may start late after this computer was off or asleep, up to 2880. New
    /// schedules use 720.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=2880))]
    missed_run_grace_minutes: Option<u32>,
    /// Shell command that must exit with 0 before a scheduled run starts. Pass "" to remove it.
    #[arg(long)]
    precheck: Option<String>,
    /// Seconds before the precheck is stopped and the run is skipped (default 60).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(super::options::MAX_PRECHECK_SECONDS)))]
    precheck_timeout: Option<u32>,
    /// Extra options for the agent, such as "--model opus". Pass "" to remove them.
    #[arg(long, allow_hyphen_values = true)]
    extra_agent_args: Option<String>,
    /// Continue the last run's conversation instead of starting a new one each time.
    #[arg(long, conflicts_with = "fresh_session")]
    pub reuse_session: bool,
    /// Start a new conversation for every run. This is the default.
    #[arg(long)]
    fresh_session: bool,
}

impl RunOptions {
    pub fn is_empty(&self) -> bool {
        self.missed_run_grace_minutes.is_none()
            && self.precheck.is_none()
            && self.precheck_timeout.is_none()
            && self.extra_agent_args.is_none()
            && !self.reuse_session
            && !self.fresh_session
    }

    /// What was not passed stays as it is.
    pub fn apply(self, mut options: Options) -> io::Result<Options> {
        options.grace_minutes = self.missed_run_grace_minutes.or(options.grace_minutes);
        let filled = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        if let Some(command) = self.precheck {
            let timeout_seconds = options.precheck.map_or(60, |p| p.timeout_seconds);
            options.precheck = filled(command).map(|command| Precheck {
                command,
                timeout_seconds,
            });
        }
        if let Some(seconds) = self.precheck_timeout {
            options
                .precheck
                .as_mut()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--precheck-timeout requires --precheck",
                    )
                })?
                .timeout_seconds = seconds;
        }
        if let Some(args) = self.extra_agent_args {
            options.extra_args = filled(args);
        }
        options.reuse_session =
            self.reuse_session || (options.reuse_session && !self.fresh_session);
        Ok(options)
    }
}

/// The hour and minute of a preset's 24-hour `time`, which is 09:00 when none is given.
pub fn clock(time: Option<&str>) -> io::Result<(u8, u8)> {
    let bad = |s| io::Error::new(io::ErrorKind::InvalidInput, s);
    let time = time.unwrap_or("09:00");
    let (hour, minute) = time
        .split_once(':')
        .filter(|(h, m)| h.len() <= 2 && m.len() == 2)
        .ok_or_else(|| bad("expected a 24-hour time HH:MM"))?;
    let digits = |s: &str, max: u8| {
        s.bytes()
            .all(|ch| ch.is_ascii_digit())
            .then(|| s.parse::<u8>().ok())
            .flatten()
            .filter(|n| *n <= max)
    };
    let hour = digits(hour, 23).ok_or_else(|| bad("invalid calendar hour"))?;
    let minute = digits(minute, 59).ok_or_else(|| bad("invalid calendar minute"))?;
    Ok((hour, minute))
}
