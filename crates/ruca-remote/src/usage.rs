//! Aggregate token measurements for a single approved worktree.
pub const CAPABILITY: &str = "ruca.usage.nativeTurns.v1";
pub const METHOD: &str = "ruca:nativeTurns";
fn days() -> u16 {
    30
}
#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    #[arg(long, allow_hyphen_values = true)]
    pub worktree: String,
    /// Number of UTC calendar days including the last selected day.
    #[arg(long,default_value_t=days(),value_parser=clap::value_parser!(u16).range(1..=366))]
    #[serde(default = "days")]
    pub days: u16,
    /// Include turns starting at or before this Unix millisecond timestamp.
    #[arg(long)]
    pub through_ms: Option<u64>,
    /// Split results into UTC days.
    #[arg(long)]
    #[serde(default)]
    pub daily: bool,
}
