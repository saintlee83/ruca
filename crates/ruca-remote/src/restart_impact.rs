//! A read-only snapshot of transient work in the paired Ruca host process.
//! A snapshot never authorizes a shutdown or predicts what a supervisor will stop.
pub const METHOD: &str = "ruca.host.restartImpact";
pub const CAPABILITY: &str = "ruca.host.restart-impact.v1";
