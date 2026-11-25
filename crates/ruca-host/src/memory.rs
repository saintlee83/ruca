//! Opt-in in-memory samples for this headless host and its operating system.
mod worktrees;
use crate::shares::{DENIED, Fault, INVALID};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};
pub(super) use worktrees::{Worktrees, owner};

const UNAVAILABLE: Fault = (
    "diagnostics_unavailable",
    "Could not measure host resources",
);

pub(super) struct Memory {
    system: System,
    pid: Pid,
    history: VecDeque<u64>,
    last: Instant,
    #[cfg(target_os = "macos")]
    cpu_clock: (Instant, u64),
    snapshot: Option<Value>,
}

impl Memory {
    pub fn new() -> anyhow::Result<Mutex<Self>> {
        let mut memory = Self {
            system: System::new()?,
            pid: Pid::from_u32(std::process::id()),
            history: VecDeque::new(),
            last: Instant::now(),
            #[cfg(target_os = "macos")]
            cpu_clock: ruca_sessions::resources::current_cpu_clock()?,
            snapshot: None,
        };
        memory.process();
        memory.last = Instant::now();
        Ok(Mutex::new(memory))
    }

    fn process(&mut self) {
        let kind = ProcessRefreshKind::nothing().without_tasks().with_memory();
        #[cfg(not(target_os = "macos"))]
        let kind = kind.with_cpu();
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::Some(&[self.pid]), true, kind);
    }

    pub fn read(grant: Option<&Mutex<Self>>, params: &Value) -> Result<Value, Fault> {
        let mut sampler = grant.ok_or(DENIED)?.lock().map_err(|_| UNAVAILABLE)?;
        if !params.as_object().is_some_and(|fields| fields.is_empty()) {
            return Err(INVALID);
        }
        let elapsed = sampler.last.elapsed();
        if let Some(previous) = &sampler.snapshot
            && elapsed < Duration::from_secs(1)
        {
            return Ok(previous.clone());
        }
        if sampler.snapshot.is_none() && elapsed < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL {
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL - elapsed);
        }
        sampler.process();
        sampler
            .system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let process = sampler.system.process(sampler.pid).ok_or(UNAVAILABLE)?;
        let rss = process.memory();
        #[cfg(not(target_os = "macos"))]
        let cpu = process.cpu_usage();
        #[cfg(target_os = "macos")]
        let cpu = {
            let sample = ruca_sessions::resources::current_cpu_clock().map_err(|_| UNAVAILABLE)?;
            let (at, ns) = std::mem::replace(&mut sampler.cpu_clock, sample);
            sample.1.saturating_sub(ns) as f64 * 100.0
                / sample.0.duration_since(at).as_nanos() as f64
        };
        let total = sampler.system.total_memory();
        if total == 0 || rss == 0 || !cpu.is_finite() {
            return Err(UNAVAILABLE);
        }
        let free = sampler.system.free_memory().min(total);
        let (available, source) = if cfg!(target_os = "linux") {
            (
                sampler.system.available_memory().clamp(free, total),
                "proc-meminfo",
            )
        } else {
            (free, "free-memory")
        };
        let used = total - available;
        let load = if cfg!(windows) {
            0.0
        } else {
            System::load_average().map_err(|_| UNAVAILABLE)?.one
        };
        if !load.is_finite() {
            return Err(UNAVAILABLE);
        }
        let cpus = std::thread::available_parallelism()
            .map_err(|_| UNAVAILABLE)?
            .get();
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| UNAVAILABLE)?
            .as_millis() as u64;
        if sampler.history.len() == 60 {
            sampler.history.pop_front();
        }
        sampler.history.push_back(rss);
        let zero = json!({"cpu":0,"memory":0});
        let result = json!({
            "app":{"main":{"cpu":cpu,"memory":rss},"renderer":zero,"other":zero,"cpu":cpu,"memory":rss,"history":sampler.history},
            "worktrees":[],
            "host":{"totalMemory":total,"freeMemory":free,"availableMemory":available,"availableMemorySource":source,
                "usedMemory":used,"memoryUsagePercent":(used as f64/total as f64)*100.0,"cpuCoreCount":cpus,"loadAverage1m":load},
            "processMemoryMetric":if cfg!(windows) {"working-set"} else {"rss"},
            "totalCpu":cpu,"totalMemory":rss,"collectedAt":at,"rucaScope":"host-process"
        });
        sampler.last = Instant::now();
        sampler.snapshot = Some(result.clone());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_snapshot_uses_real_consistent_values_and_only_this_process() {
        let params = json!({});
        assert_eq!(Memory::read(None, &params).unwrap_err(), DENIED);
        let grant = Memory::new().unwrap();
        assert_eq!(
            Memory::read(Some(&grant), &json!({"pid":1})).unwrap_err(),
            INVALID
        );
        let first = Memory::read(Some(&grant), &params).unwrap();
        let h = &first["host"];
        let total = h["totalMemory"].as_u64().unwrap();
        assert!(total > 0 && first["totalMemory"].as_u64().unwrap() > 0);
        assert_eq!(
            h["usedMemory"].as_u64().unwrap() + h["availableMemory"].as_u64().unwrap(),
            total
        );
        assert_eq!(first["totalMemory"], first["app"]["main"]["memory"]);
        assert_eq!(first["app"]["history"], json!([first["totalMemory"]]));
        assert_eq!(Memory::read(Some(&grant), &params).unwrap(), first);
    }
}
