//! One subagent of a running turn is stopped, the turn and the others go on.
use super::*;
use ruca_sessions::chat::subagents::State;

fn agents(turn: &Turn) -> Vec<(&str, State, &str)> {
    let agents = turn.steps.iter().filter_map(|step| step.agent.as_ref());
    agents
        .map(|agent| (&*agent.name, agent.state, &*agent.answer.text))
        .collect()
}

#[test]
fn one_subagent_is_stopped_and_the_turn_goes_on() -> io::Result<()> {
    alone("stops::one_subagent_is_stopped_and_the_turn_goes_on", |f| {
        f.send("steer-agents")?;
        // The reply has come, but the input stays open while subagents run.
        let session = f.until(|chats| {
            let turn = chats.history(f.id, None, 1)?.pop().unwrap();
            let open = chats.subagent_stops(f.id)?.is_some();
            Ok((open && turn.answer == "started").then_some(turn.session))
        })?;
        let chats = f.chats()?;
        let refused = || {
            f.until(|chats| {
                let stops = chats.subagent_stops(f.id)?.unwrap();
                Ok(stops.asked.get("a").cloned().flatten())
            })
        };
        assert!(!chats.stop_subagent(f.id, session, "c")?);
        assert!(!chats.stop_subagent(f.id, Uuid::new_v4(), "a")?);
        assert!(chats.stop_subagent(f.id, session, "a")?);
        assert!(refused()?.ends_with("Claude said: busy"));
        assert!(chats.stop_subagent(f.id, session, "a")?);
        // Claude said yes and the subagent works on.
        assert!(refused()?.starts_with("Claude did not stop it."));
        assert!(chats.stop_subagent(f.id, session, "a")?);
        assert!(!chats.stop_subagent(f.id, session, "a")?);
        let turn = f.until(|chats| {
            let turn = chats.history(f.id, None, 1)?.pop().unwrap();
            Ok((agents(&turn)[0].1 != State::Working).then_some(turn))
        })?;
        assert_eq!(turn.state, "running");
        assert_eq!(
            agents(&turn),
            [("a", State::Stopped, ""), ("b", State::Working, "")]
        );
        assert!(!chats.stop_subagent(f.id, session, "a")?);
        fs::write(f.dir.join("go"), "")?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "completed", "{:?}", turn.error);
        assert_eq!(turn.answer, "started\n\ndone");
        assert_eq!(
            agents(&turn),
            [
                ("a", State::Stopped, ""),
                ("b", State::Completed, "report b")
            ]
        );
        let written = fs::read_to_string(f.dir.join("stops.jsonl"))?;
        let request = json!({"subtype":"stop_task","task_id":"task-a"});
        let written: Vec<Value> = written
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(written, vec![request; 3]);
        assert!(!chats.stop_subagent(f.id, session, "b")?);
        assert!(chats.subagent_stops(f.id)?.is_none());
        Ok(())
    })
}

#[test]
fn a_claude_that_does_not_say_what_it_can_gets_no_request() -> io::Result<()> {
    alone(
        "stops::a_claude_that_does_not_say_what_it_can_gets_no_request",
        |f| {
            f.send("agents-old")?;
            f.until(|chats| {
                assert!(chats.subagent_stops(f.id)?.is_none());
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                Ok((turn.state == "completed").then_some(()))
            })
        },
    )
}

#[test]
fn background_commands_are_stopped_like_subagents() -> io::Result<()> {
    alone(
        "stops::background_commands_are_stopped_like_subagents",
        |f| {
            f.send("steer-commands")?;
            let running = |turn: &Turn| turn.steps.iter().filter(|s| s.task().is_some()).count();
            let session = f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                let open = chats.subagent_stops(f.id)?.is_some();
                // The reply has come, but the input stays open while they run.
                let ready = open && running(&turn) == 4 && turn.answer == "started";
                Ok(ready.then_some(turn.session))
            })?;
            let chats = f.chats()?;
            for (left, call) in [(3, "a"), (2, "web")] {
                assert!(chats.stop_subagent(f.id, session, call)?);
                f.until(|chats| {
                    let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                    Ok((running(&turn) == left).then_some(()))
                })?;
            }
            assert!(chats.stop_subagent(f.id, session, "db")?);
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed", "{:?}", turn.error);
            let commands = turn.steps.iter().filter_map(|s| s.background.as_ref());
            let states: Vec<_> = commands.map(|command| command.state).collect();
            assert_eq!(states, [State::Stopped; 3]);
            let written = fs::read_to_string(f.dir.join("stops.jsonl"))?;
            let tasks: Vec<Value> = written
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["task_id"].clone())
                .collect();
            assert_eq!(tasks, ["task-a", "task-web", "task-db"]);
            Ok(())
        },
    )
}

#[test]
fn a_reply_after_the_end_of_background_work_can_ask() -> io::Result<()> {
    alone(
        "stops::a_reply_after_the_end_of_background_work_can_ask",
        |f| {
            for (mode, answer) in [
                ("steer-agent-round", "round 1\n\ndone"),
                ("steer-command-round", "round 1\n\ndone"),
                ("steer-midway", "round 1\n\ndone"),
                ("steer-rounds", "round 1\n\nround 2\n\ndone"),
            ] {
                f.send(mode)?;
                for _ in 0..answer.matches("round").count() {
                    let ask = f.waiting()?;
                    let chats = f.chats()?;
                    // It takes messages too.
                    assert!(chats.steerable(f.id)?.is_some());
                    assert!(chats.answer_ask(f.id, ask.item, &Answer::Once)?);
                }
                let turn = f.settled()?;
                assert_eq!(turn.state, "completed", "{mode}: {:?}", turn.error);
                assert_eq!(turn.answer, answer);
            }
            Ok(())
        },
    )
}

#[test]
fn a_turn_ends_when_no_reply_follows() -> io::Result<()> {
    alone("stops::a_turn_ends_when_no_reply_follows", |f| {
        f.send("steer-idle")?;
        let session = f.until(|chats| {
            let turn = chats.history(f.id, None, 1)?.pop().unwrap();
            let open = chats.subagent_stops(f.id)?.is_some();
            Ok((open && turn.answer == "started").then_some(turn.session))
        })?;
        assert!(f.chats()?.stop_subagent(f.id, session, "web")?);
        let turn = f.settled()?;
        assert_eq!(turn.state, "completed", "{:?}", turn.error);
        Ok(())
    })
}
