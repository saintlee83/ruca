//! What a turn's subagents did, one line for each step.
use ruca_sessions::chat::steps::{MESSAGE, Step};

pub fn tree(steps: &[Step]) -> Vec<String> {
    let mut lines = vec![];
    for step in steps {
        let Some(agent) = &step.agent else {
            lines.push(match &step.detail {
                Some(said) if step.action == MESSAGE => said.clone(),
                _ => format!("{} {}", step.action, step.target),
            });
            continue;
        };
        let counted = |count: Option<u64>| count.map_or("no".to_owned(), |count| count.to_string());
        let mut line = format!(
            "{}: {:?}, {} calls, {} tokens",
            agent.name,
            agent.state,
            counted(agent.calls.map(|calls| calls as u64)),
            counted(agent.tokens)
        );
        if !agent.answer.text.is_empty() {
            line = format!("{line} = {}", agent.answer.text);
        }
        lines.push(line);
        lines.extend(tree(&agent.steps).iter().map(|line| format!("  {line}")));
    }
    lines
}
