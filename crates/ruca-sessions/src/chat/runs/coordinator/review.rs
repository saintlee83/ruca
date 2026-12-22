//! Stable launch inputs only. Activity, queue clocks and worker results
//! must not invalidate a plan as predecessors finish.
use super::*;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    task_id: Uuid,
    bot_id: Uuid,
    saved: String,
    provider: Provider,
    parent: Option<String>,
    requires: Vec<String>,
    instructions: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub run_id: Uuid,
    pub version: String,
    pub objective: String,
    pub max_concurrent: u8,
    #[serde(skip)]
    directory: Vec<u8>,
    tasks: Vec<Item>,
}

fn directory(path: &Path) -> io::Result<Vec<u8>> {
    Ok(control::file_id(&control::open_directory(path)?)?.to_vec())
}

pub(super) fn fingerprint(provider: Provider, cwd: &Path, prompt: &str) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&(provider, directory(cwd)?, prompt))?;
    Ok(digest(&SHA256, &bytes).as_ref().to_vec())
}

impl Review {
    pub(in crate::chat::runs) fn input(
        &self,
        id: Uuid,
        provider: Provider,
        cwd: &Path,
    ) -> io::Result<Vec<u8>> {
        let task = self
            .tasks
            .iter()
            .find(|t| t.task_id == id && t.provider == provider)
            .ok_or_else(changed)?;
        if directory(cwd)? != self.directory {
            return Err(changed());
        }
        let bytes = serde_json::to_vec(&(provider, &self.directory, &task.instructions))?;
        Ok(digest(&SHA256, &bytes).as_ref().to_vec())
    }
}

impl Runs<'_> {
    pub fn review_coordinator(&self, run: Uuid, limit: u8) -> io::Result<Review> {
        let _tx = self.db().unchecked_transaction().map_err(db_err)?;
        self.review_snapshot(run, limit)
    }

    pub(in crate::chat::runs) fn review_snapshot(
        &self,
        run: Uuid,
        limit: u8,
    ) -> io::Result<Review> {
        if run.is_nil() || !(1..=8).contains(&limit) {
            return Err(invalid("Choose 1 to 8 workers"));
        }
        let row = self.show(run)?;
        let mut tasks = Vec::new();
        let mut bytes = 0;
        for task in self.task_states(run)? {
            let task_id = task.id.parse::<Uuid>().map_err(io::Error::other)?;
            let bot_id = task.bot.parse::<Uuid>().map_err(io::Error::other)?;
            if task_id.is_nil() || bot_id.is_nil() {
                return Err(changed());
            }
            let bot = self.chats.bot(bot_id)?;
            let prompt = self.chats.saved_prompt(bot_id, &task.saved)?;
            let same:bool=self.db().query_row(
                "SELECT EXISTS(SELECT 1 FROM run_tasks WHERE id=? AND run=? AND bot=? AND prompt=?)",
                params![task.id,row.id,task.bot,prompt],|r|r.get(0)).map_err(db_err)?;
            if bot.cwd != self.cwd || !same {
                return Err(changed());
            }
            let instructions = bot
                .role
                .context(&prompt, &self.chats.memory_context(&task.bot)?);
            bytes += instructions.len();
            if bytes > 1024 * 1024 {
                return Err(invalid(
                    "Choose at most 1 MiB of combined task instructions",
                ));
            }
            tasks.push(Item {
                task_id,
                bot_id,
                provider: bot.provider,
                saved: task.saved,
                parent: task.parent,
                requires: task.requires,
                instructions,
            });
        }
        let directory = directory(&self.cwd)?;
        let payload = serde_json::to_vec(&(
            "ruca.run-plan.v1",
            run,
            row.created_ms,
            &row.objective,
            &self.workspace,
            &directory,
            limit,
            &tasks,
        ))?;
        let version = hex::encode(digest(&SHA256, &payload));
        Ok(Review {
            run_id: run,
            version,
            objective: row.objective,
            max_concurrent: limit,
            directory,
            tasks,
        })
    }
}
