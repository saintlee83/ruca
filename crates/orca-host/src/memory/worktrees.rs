//! Terminal-only paired snapshots and local owner snapshots have distinct caches and totals.
use super::*;
use crate::worktree_ps::Grant;
use orca_workspace::Store;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) struct Worktrees {
    grants: Vec<Grant>,
    owner: bool,
    cache: Mutex<Cache>,
}
#[derive(Default)]
struct Cache {
    last: Option<(Instant, Value)>,
    history: BTreeMap<String, VecDeque<u64>>,
}
#[derive(Default)]
struct Row {
    sessions: Vec<Value>,
    chats: Vec<Value>,
    cpu: f64,
    memory: u64,
}
impl Worktrees {
    pub fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        owner: bool,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            grants: Grant::capture(store, paths, credentials, !owner)?,
            owner,
            cache: Mutex::default(),
        })
    }

    pub fn read(
        &self,
        store: &Store,
        host: Option<&Mutex<Memory>>,
        params: &Value,
    ) -> Result<Value, Fault> {
        if !params.as_object().is_some_and(|p| p.is_empty()) {
            return Err(INVALID);
        }
        let mut cache = self.cache.lock().map_err(|_| UNAVAILABLE)?;
        let active = self
            .grants
            .iter()
            .map(|g| g.active(store))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((at, snapshot)) = &cache.last
            && at.elapsed() < Duration::from_secs(1)
        {
            return Ok(snapshot.clone());
        }
        let mut value = Memory::read(host, params)?;
        let dirs = self
            .grants
            .iter()
            .map(|g| (g.share.session_cwd.as_path(), g.share.directory()))
            .collect::<Vec<_>>();
        let mut report = orca_sessions::resources::measure(store.profile_dir(), &dirs, self.owner)
            .map_err(|_| UNAVAILABLE)?;
        report.rows.sort_by_key(|m| m.root.session);
        let mut grouped = BTreeMap::<usize, Row>::new();
        let (mut agent_cpu, mut agent_memory) = (0., 0u64);
        for measured in report.rows {
            let root = measured.root;
            let row = grouped.entry(root.workspace).or_default();
            let (cpu, memory) = (measured.cpu, measured.memory);
            row.cpu += cpu;
            row.memory = row.memory.saturating_add(memory);
            if let Some((id, agent)) = root.chat {
                agent_cpu += cpu;
                agent_memory = agent_memory.saturating_add(memory);
                row.chats.push(json!({"agentSessionId":id,"agent":agent,"name":null,"cpu":cpu,"memory":memory}));
            } else {
                row.sessions.push(json!({"sessionId":root.session,"pid":root.pid,"paneKey":null,"cpu":cpu,"memory":memory}));
            }
        }
        let mut rows = Vec::new();
        let mut total_cpu = value["app"]["cpu"].as_f64().ok_or(UNAVAILABLE)?;
        let mut total_memory = value["app"]["memory"].as_u64().ok_or(UNAVAILABLE)?;
        for (index, row) in grouped {
            let g = &self.grants[index];
            let w = &active[index];
            let meta = store
                .workspace_metadata(&g.project, w, Default::default())
                .map_err(|_| UNAVAILABLE)?;
            let name = meta
                .name
                .as_deref()
                .unwrap_or_else(|| crate::catalog::worktree_name(&g.project, w));
            let history = cache.history.entry(g.share.id.clone()).or_default();
            if history.len() == 60 {
                history.pop_front();
            }
            history.push_back(row.memory);
            total_cpu += row.cpu;
            total_memory = total_memory.saturating_add(row.memory);
            let mut obj = json!({"worktreeId":g.share.id,"worktreeName":name,"repoId":crate::catalog::repo_id(&g.project),"repoName":g.project.name,
                "sessions":row.sessions,"cpu":row.cpu,"memory":row.memory,"history":history});
            if self.owner {
                obj["chats"] = row.chats.into();
            }
            rows.push(obj);
        }
        value["worktrees"] = rows.into();
        value["totalCpu"] = total_cpu.into();
        value["totalMemory"] = total_memory.into();
        value["rucaScope"] = "host-and-selected-worktrees".into();
        value["rucaUnmeasuredTerminals"] = report.missing_terminals.into();
        if self.owner {
            value["agentProcesses"] = json!({"cpu":agent_cpu,"memory":agent_memory});
            value["rucaUnmeasuredChats"] = report.missing_chats.into();
        }
        for g in &self.grants {
            g.active(store)?;
        }
        cache.last = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

pub(crate) fn owner(paths: &[PathBuf]) -> anyhow::Result<()> {
    let store = Store::open_default()?;
    let selected = Worktrees::open(&store, paths, &[], true)?;
    let result = selected
        .read(&store, Some(&Memory::new()?), &json!({}))
        .map_err(|(code, message)| anyhow::anyhow!("{code}: {message}"))?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
