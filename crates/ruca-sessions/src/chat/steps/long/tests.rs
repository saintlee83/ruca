use super::*;
use crate::chat::{
    Provider,
    edits::Edit,
    steps::{Steer, merge, observe},
};
use serde_json::json;

fn read(file: &str) -> Step {
    Step {
        action: "Read".into(),
        target: file.into(),
        ..Step::default()
    }
}

fn at(place: usize) -> Step {
    Step {
        after: Some(place),
        ..read("a.rs")
    }
}

fn places(steps: &[Step]) -> Vec<Option<usize>> {
    steps.iter().map(Step::after).collect()
}

#[test]
fn a_step_keeps_the_place_where_it_began() {
    let call = |id: &str| {
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": "a.rs"}}]}})
    };
    let mut steps = vec![];
    observe(&mut steps, Provider::Claude, &call("a"), 1);
    place(&mut steps, 0);
    observe(&mut steps, Provider::Claude, &call("b"), 1);
    place(&mut steps, 7);
    // Told again, and ended, after more was said.
    let result = json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "a", "content": "text"}]}});
    observe(&mut steps, Provider::Claude, &result, 2);
    let again = Step {
        id: Some("a".into()),
        ..read("a.rs")
    };
    assert!(merge(&mut steps, vec![again]));
    place(&mut steps, 20);
    assert_eq!(places(&steps), [Some(0), Some(7)]);

    // The words of an event come before its calls, and its thoughts before both.
    let thought = Step {
        action: crate::chat::timing::THOUGHT.into(),
        after: Some(20),
        ..Step::default()
    };
    let mut new = [thought.clone(), at(20)];
    assert!(behind(&mut new, 33) && !behind(&mut [thought], 33));
    assert_eq!(places(&new), [Some(20), Some(33)]);
}

#[test]
fn a_turn_of_an_earlier_ruca_reads_and_is_written_as_it_was() -> std::io::Result<()> {
    let old = r#"[{"action":"Read","target":"a.rs"},{"action":"Steered","target":"Stop","steer":{"images":[],"after":3}}]"#;
    let steps: Vec<Step> = serde_json::from_str(old)?;
    assert_eq!(places(&steps), [None, Some(3)]);
    assert!(!placed(&steps) && placed(&[at(0)]));
    let now = serde_json::to_value(&steps)?;
    assert!(now[0].get("after").is_none() && now[1].get("after").is_none());
    // It kept its first 200 steps.
    assert!(!cut_off(&vec![read("a"); 199]) && cut_off(&vec![read("a"); 200]));
    assert!(!cut_off(&vec![at(0); 200]) && cut_off(&vec![at(0); LIMIT]));
    Ok(())
}

#[test]
fn places_move_with_a_part_of_the_answer_that_is_written_anew() {
    let steer = Step {
        steer: Some(Steer {
            after: 7,
            ..Steer::default()
        }),
        ..Step::default()
    };
    for (was, now, left) in [
        // The first part grows, and the second one.
        ("AAA\nBBB", "AAAA\nBBB", [0, 4, 8, 8]),
        ("AAA\nBBB", "AAA\nBBBB", [0, 3, 8, 8]),
        ("AAA\nBBB", "\nBBB", [0, 0, 4, 4]),
        // By a line of its own too.
        ("AAA\nBBB", "AAA\nBBB\nC", [0, 3, 9, 9]),
        ("AAA\nBBB", "AAA\nBBB", [0, 3, 7, 7]),
    ] {
        let mut steps = [at(0), at(3), at(7), steer.clone()];
        let before = places(&steps);
        let moves = moved(&mut steps, was, now);
        assert_eq!(places(&steps), left.map(Some), "{now:?}");
        assert_eq!(moves, places(&steps) != before);
    }
}

#[test]
fn a_part_that_opencode_goes_on_with_is_not_taken_for_a_new_one() -> std::io::Result<()> {
    let mut parts = crate::chat::opencode::Parts::default();
    let (mut answer, mut steps) = (String::new(), vec![]);
    let mut wrote = |id: &str, text: &str, steps: &mut [Step]| {
        let part = serde_json::json!({"id": id, "type": "text", "text": text});
        let event = serde_json::json!({"type": "text", "part": part});
        let new = parts.update(&event, &mut answer, &mut false, steps);
        new.map(|new| (new, answer.len()))
    };
    assert_eq!(wrote("1", "AAA", &mut steps)?, (Some(false), 3));
    steps.push(at(3));
    assert_eq!(wrote("1", "AAA", &mut steps)?, (None, 3));
    assert_eq!(wrote("1", "AAA\nBBB", &mut steps)?, (Some(true), 7));
    assert_eq!(places(&steps), [Some(7)]);
    assert_eq!(wrote("2", "C", &mut steps)?, (Some(false), 9));
    assert_eq!(places(&steps), [Some(7)]);
    // The first words of a part that was empty.
    steps[0].after = Some(0);
    let mut parts = crate::chat::opencode::Parts::default();
    let mut answer = String::new();
    for text in ["", "All new"] {
        let part = serde_json::json!({"id": "1", "type": "text", "text": text});
        let event = serde_json::json!({"type": "text", "part": part});
        parts.update(&event, &mut answer, &mut false, &mut steps)?;
    }
    assert_eq!(places(&steps), [Some(7)]);
    Ok(())
}

#[test]
fn the_newest_steps_stay_and_what_must_be_seen_is_never_given_up() {
    let kept = [
        Step {
            failed: true,
            ..read("gone.rs")
        },
        Step {
            edit: Some(Edit::default()),
            ..read("new.rs")
        },
        Step {
            action: "ExitPlanMode".into(),
            ..Step::default()
        },
        Step {
            pulls: vec!["https://github.com/acme/app/pull/1".into()],
            ..read("x")
        },
        Step {
            started_ms: Some(1),
            ..read("still")
        },
        Step {
            notice: Some(crate::chat::decided::Notice::Decided),
            ..read("x")
        },
    ];
    let mut steps = kept.to_vec();
    steps.extend((0..20).map(|n| Step {
        output: Some(format!("output {n}")),
        ..at(n)
    }));
    let all = steps.clone();
    for _ in 0..2 {
        give_up(&mut steps, 12);
        assert_eq!(steps[..6], kept);
        assert_eq!(steps[20..], all[20..]);
        // Where they stood is still known.
        let gone = &steps[6..20];
        assert!(gone.iter().all(Step::given_up));
        assert_eq!(places(gone), places(&all[6..20]));
    }
}

#[test]
fn a_turn_of_thousands_of_steps_stays_small_and_its_outputs_whole() -> std::io::Result<()> {
    let output = "a line of output\n".repeat(200);
    let one = |n: usize| Step {
        id: Some(n.to_string()),
        output: Some(format!("{n} {output}")),
        after: Some(n),
        ..super::super::step("Ran", &output)
    };
    let mut steps: Vec<_> = (0..LIMIT).map(one).collect();
    let thought = Step {
        action: crate::chat::timing::THOUGHT.into(),
        detail: Some(output.clone()),
        ..at(0)
    };
    steps[LIMIT - 1500] = thought;
    bound(&mut steps);
    let newest = &steps[LIMIT - 1];
    assert_eq!(*newest, one(LIMIT - 1));
    // An older one has its first line, and the rest goes where long outputs are kept.
    let older = &mut steps[LIMIT - 1000];
    let short = older.output.clone().unwrap();
    assert!(short.ends_with('…') && short.chars().count() == LINE + 1);
    let all = older.all.take().unwrap();
    assert_eq!(all.start, format!("{} {output}", LIMIT - 1000));
    let thought = steps[LIMIT - 1500].clone();
    assert!(thought.detail.unwrap().ends_with('…') && thought.all.is_none());
    let size = serde_json::to_string(&steps)?.len();
    assert!(size < 3 * 1024 * 1024, "{size}");
    // Done once, it is not done again.
    let before = steps.clone();
    bound(&mut steps);
    assert!(steps == before);
    Ok(())
}
