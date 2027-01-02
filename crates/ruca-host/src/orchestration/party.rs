//! Open the single original turn of a structured worker on the requesting
//! client. No provider, desktop navigation, acknowledgement or input is involved.
use super::{
    DENIED, Fault, Grants, INVALID, Runs, Scope, Uuid, Value, brief_identity, failure, json,
    page_with_limit,
};
use ruca_remote::orchestration::Part;
use ruca_sessions::chat::runs::Task;

fn same_turn(a: &Task, b: &Task) -> bool {
    a.id == b.id
        && a.run == b.run
        && a.bot == b.bot
        && a.chat == b.chat
        && a.session_id == b.session_id
        && a.turn == b.turn
        && a.worker_state == b.worker_state
        && matches!(
            b.resource_state.as_deref(),
            Some("active" | "user_requested")
        )
}

impl Grants {
    pub(super) fn open_party(
        &self,
        scope: &Scope,
        runs: &Runs<'_>,
        run: Uuid,
        address: &str,
        part: Option<Part>,
        offset: Option<usize>,
    ) -> Result<Value, Fault> {
        if run.is_nil() || (offset.is_some() && part.is_none()) {
            return Err(INVALID);
        }
        let Some(task) = runs.open_party(run, address).map_err(failure)? else {
            return Ok(json!({"location":null,"lost":"chat"}));
        };
        let dispatch = task.id.parse::<Uuid>().map_err(|_| DENIED)?;
        let session = task.session_id.as_ref().ok_or(DENIED)?;
        let chat = task.chat.as_ref().ok_or(DENIED)?;
        let turn = task.turn.ok_or(DENIED)?;
        let complete = task.worker_state.as_deref() == Some("completed");
        let grant = self.transcripts.get(&(run, dispatch));
        // Validate the launch brief for the access flags too. Do not offer
        // to open an original message if its approval no longer matches.
        let (original, transcript) = if grant.is_some()
            || (matches!(part, Some(Part::Answer)) && complete && scope.output)
        {
            let (original, brief) = runs.recorded_dispatch(run, dispatch).map_err(failure)?;
            if !same_turn(&task, &original.task) || original.session != *session {
                return Err(DENIED);
            }
            let granted = grant.is_some_and(|key| key == &brief_identity(&scope.grant, &brief));
            (Some(original), granted)
        } else {
            (None, false)
        };
        let answer = complete && (scope.output || transcript);
        let mut result = json!({
            "location":{"kind":"chat", "sessionId":chat, "workerSessionId":session,
                "dispatchId":dispatch, "runId":run, "turn":turn, "name":task.saved,
                "workerState":task.worker_state, "worktreeId":crate::agents::workspace_id(&scope.grant.share)},
            "access":{"prompt":transcript,"answer":answer}
        });
        let Some(part) = part else {
            return Ok(result);
        };
        let original = original.ok_or(DENIED)?;
        let text = match part {
            Part::Prompt if transcript => &original.prompt,
            Part::Answer if answer => &original.answer,
            _ => return Err(DENIED),
        };
        let mut page =
            page_with_limit(text, offset.unwrap_or_default(), 4096).map_err(|_| INVALID)?;
        if !runs
            .open_party(run, address)
            .map_err(failure)?
            .is_some_and(|now| same_turn(&task, &now))
        {
            return Err(DENIED);
        }
        page["part"] = json!(part);
        result["page"] = page;
        Ok(result)
    }
}
