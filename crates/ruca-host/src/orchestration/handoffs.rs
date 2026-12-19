use super::*;
use ruca_sessions::chat::delegation::{Approval, Handoff, Target};
use std::collections::BTreeMap;

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Permit one owner-approved saved task on this directed bot handoff.
    #[arg(long,num_args=5,value_names=["REQUEST","SENDER","PARENT_CHAT","RECIPIENT","SAVED"],action=clap::ArgAction::Append,requires="run_session_worker")]
    allow_run_handoff: Vec<String>,
    /// Read the state of one existing bot handoff in a shared run workspace.
    #[arg(long, value_name = "REQUEST")]
    share_run_handoff: Vec<Uuid>,
    /// Also read the first completed answer for this exact bot handoff.
    #[arg(long, value_name = "REQUEST")]
    share_handoff_output: Vec<Uuid>,
}
impl Options {
    pub(super) fn empty(&self) -> bool {
        self.allow_run_handoff.is_empty()
            && self.share_run_handoff.is_empty()
            && self.share_handoff_output.is_empty()
    }
}

pub(super) struct Access {
    slots: BTreeMap<Uuid, Approval>,
    output: BTreeSet<Uuid>,
}
impl Access {
    pub(super) fn open(chats: &Chats, scopes: &[Scope], o: Options) -> Result<Self> {
        ensure!(
            o.allow_run_handoff.len() / 5
                + o.share_run_handoff.len()
                + o.share_handoff_output.len()
                <= 128,
            "Select at most 128 handoff grants"
        );
        let mut slots = BTreeMap::new();
        for values in o.allow_run_handoff.chunks_exact(5) {
            let [request, sender, parent, recipient, saved] = values else {
                unreachable!()
            };
            let request = request.parse()?;
            ensure!(
                !slots.contains_key(&request),
                "Use one unique request UUID per approved handoff"
            );
            let approval = Approval::reserve(
                chats,
                Target {
                    request,
                    sender: sender.parse()?,
                    parent: parent.parse()?,
                    recipient: recipient.parse()?,
                    saved: saved.clone(),
                },
            )?;
            slots.insert(request, approval);
        }
        for &id in o.share_run_handoff.iter().chain(&o.share_handoff_output) {
            if let std::collections::btree_map::Entry::Vacant(v) = slots.entry(id) {
                v.insert(Approval::existing(chats, id)?);
            }
        }
        ensure!(
            slots.values().all(|g| scopes
                .iter()
                .any(|s| s.grant.share.session_cwd == g.directory())),
            "Select a shared run workspace for every handoff"
        );
        Ok(Self {
            slots,
            output: o.share_handoff_output.into_iter().collect(),
        })
    }
    pub(super) fn enabled(&self) -> bool {
        !self.slots.is_empty()
    }
    fn get(&self, cwd: &Path, request: Uuid) -> Result<&Approval, Fault> {
        self.slots
            .get(&request)
            .filter(|s| s.directory() == cwd)
            .ok_or(DENIED)
    }
    fn metadata(&self, grant: &Approval, record: Option<&Handoff>) -> Value {
        let target = grant.target();
        json!({"request":target.request,"sender":target.sender,"parentChat":target.parent,"recipient":target.recipient,
            "saved":target.saved,"canDispatch":grant.can_launch(),"canReadOutput":self.output.contains(&target.request),
            "childChat":record.map(|r|&r.child_chat),"turn":record.map(|r|r.turn),
            "state":record.map_or("ready",|r|r.state.as_str())})
    }

    /// Each route checks the request grant, worktree and original direction
    /// before reading any receipt. Prompt text and raw errors stay on the host.
    pub(super) fn query(
        &self,
        chats: &Chats,
        cwd: &Path,
        cmd: &Command,
        worker: Option<&Executable>,
    ) -> Result<Value, Fault> {
        match *cmd {
            Dispatch { task, dry_run } => {
                let g = self.get(cwd, task)?;
                if !g.can_launch() {
                    return Err(DENIED);
                }
                let record = if dry_run {
                    g.status(chats, false).map_err(failure)?
                } else {
                    let executable = worker.ok_or(DENIED)?.check()?;
                    Some(g.dispatch(chats, executable).map_err(failure)?)
                };
                Ok(json!({"dryRun":dry_run,"dispatch":self.metadata(g,record.as_ref())}))
            }
            DispatchShow { task } => {
                let g = self.get(cwd, task)?;
                let record = g.status(chats, false).map_err(failure)?;
                Ok(json!({"dispatch":self.metadata(g,record.as_ref())}))
            }
            RequestShow { request } => {
                let g = self.get(cwd, request)?;
                let record = g.status(chats, false).map_err(failure)?.ok_or(INVALID)?;
                Ok(json!({"request":self.metadata(g,Some(&record))}))
            }
            Outcome { message_id, offset } => {
                let g = self.get(cwd, message_id)?;
                if !self.output.contains(&message_id) {
                    return Err(DENIED);
                }
                let record = g.status(chats, true).map_err(failure)?.ok_or(INVALID)?;
                let mut reply = json!({"request":message_id,"state":record.state,"turn":record.turn,
                    "settled":!matches!(record.state.as_str(),"queued"|"running")});
                if let Some(answer) = record.answer {
                    let mut page = text_page(&answer, offset).map_err(failure)?;
                    reply["answer"] = page["text"].take();
                    reply["next"] = page["next"].take();
                    reply["more"] = page["more"].take();
                } else if offset != 0 {
                    return Err(INVALID);
                }
                Ok(reply)
            }
            SessionWorkers { session } => {
                let mut rows = Vec::new();
                let mut visible = false;
                for g in self
                    .slots
                    .values()
                    .filter(|g| g.directory() == cwd && g.target().parent == session)
                {
                    match g.status(chats, false) {
                        Ok(None) => visible = true,
                        Ok(Some(record)) => {
                            visible = true;
                            rows.push(self.metadata(g, Some(&record)));
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                            ) =>
                        {
                            continue;
                        }
                        Err(e) => return Err(failure(e)),
                    }
                }
                if !visible {
                    return Err(DENIED);
                }
                Ok(json!({"session":session,"workers":rows}))
            }
            _ => Err(INVALID),
        }
    }
}
