use super::*;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Fake(Arc<AtomicUsize>);
impl Dictionary for Fake {
    fn language(&self) -> &str {
        "en-US"
    }
    fn wrong(&mut self, word: &str) -> Option<bool> {
        self.0.fetch_add(1, Ordering::Relaxed);
        (word != "fail").then_some(word == "wrld")
    }
}

fn receive(worker: &mut Worker) {
    let reply = worker.replies.recv_timeout(Duration::from_secs(5)).unwrap();
    worker.accept(reply);
}

#[test]
fn local_checker_batches_once_and_reuses_results_after_the_first_frame() {
    let calls = Arc::new(AtomicUsize::new(0));
    let fake = Fake(calls.clone());
    let mut worker = Worker::start(move || Some(fake));
    receive(&mut worker);
    let (available, label) = worker.status();
    assert!(available && label.contains("en-US"));
    let words = ["world", "wrld", "wrld"];
    assert_eq!(worker.check(&words), [false; 3]);
    assert!(worker.pending());
    receive(&mut worker);
    assert!(!worker.pending());
    for _ in 0..5 {
        assert_eq!(worker.check(&words), [false, true, true]);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    // A failed dictionary invalidates all old answers.
    worker.check(&["fail"]);
    receive(&mut worker);
    assert!(!worker.status().0);
    assert_eq!(worker.check(&words), [false; 3]);
    assert!(worker.waiting.is_empty() && worker.known.is_empty());
}

#[test]
fn an_unavailable_dictionary_leaves_text_unmarked() {
    let mut worker = Worker::start(|| None::<Fake>);
    receive(&mut worker);
    let (available, label) = worker.status();
    assert!(!available && label.contains("dictionary"));
    assert!(!worker.pending());
    assert_eq!(worker.check(&["wrld"]), [false]);
    assert!(worker.waiting.is_empty());
}

#[test]
fn checked_word_memoization_is_bounded() {
    let mut worker = Worker::start(|| Some(Fake(Arc::default())));
    receive(&mut worker);
    for round in 0..=HISTORY / BATCH {
        let values: Vec<_> = (0..BATCH).map(|v| format!("word{round}x{v}")).collect();
        let words: Vec<_> = values.iter().map(String::as_str).collect();
        worker.check(&words);
        receive(&mut worker);
    }
    assert_eq!(worker.known.len(), HISTORY);
    assert_eq!(worker.order.len(), HISTORY);
    assert!(!worker.known.contains_key(&Id::new("word0x0")));
}

#[test]
fn dictionary_names_are_normalized_locale_tags_only() {
    use super::super::locales;
    assert_eq!(
        locales(["de_DE.UTF-8", "de-de", "de", "en_GB@spell", "C"].into_iter()),
        ["de_DE", "de", "en_GB"]
    );
    assert_eq!(locales(["C.UTF-8"].into_iter()), ["en_US", "en"]);
    assert!(
        locales(
            [
                "../../tmp",
                "file:///etc",
                "en/..",
                "en_GB/else",
                "../en",
                "usr_bin",
                "en___GB"
            ]
            .into_iter()
        )
        .is_empty()
    );
}
