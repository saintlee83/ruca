use super::{DENIED, Fault, Grants, INVALID, Store, Value, bounded, io};
use crate::linear_context;
use ruca_workspace::linear::shared_views::TaskUpdate;

impl Grants {
    pub(crate) fn update_task(
        &self,
        store: &Store,
        contexts: &linear_context::Grants,
        mut params: Value,
    ) -> Result<Value, Fault> {
        if self.task_writes.is_empty() {
            return Err(DENIED);
        }
        let obj = params.as_object_mut().ok_or(INVALID)?;
        let target = ["input", "current", "context", "workspaceId"]
            .into_iter()
            .filter_map(|key| obj.remove(key).map(|v| (key.to_owned(), v)))
            .collect();
        let target = serde_json::from_value(Value::Object(target)).map_err(|_| INVALID)?;
        let update = TaskUpdate::parse(params).map_err(|_| INVALID)?;
        match self.with_write_target(
            store,
            contexts,
            target,
            &self.task_writes,
            |account, target, hold| account.update_issue_task(store, target, &update, hold),
        )? {
            Ok(result) => bounded(result),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err((
                "linear_invalid_label",
                "No unique label on the issue's team matched. Use its UUID.",
            )),
            Err(_) => Err((
                "linear_write_unconfirmed",
                "Could not confirm the task fields. Check the issue before retrying.",
            )),
        }
    }
}
