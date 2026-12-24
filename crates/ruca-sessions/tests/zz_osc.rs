use ruca_terminal::{Callbacks, Parser, Screen};
#[derive(Default)]
struct T(usize);
impl Callbacks for T {
    fn set_window_title(&mut self, _: &mut Screen, t: &[u8]) {
        self.0 = t.len();
    }
}
fn rss() -> usize {
    let o = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}
#[test]
fn endless() {
    let n = |x| std::num::NonZeroU16::new(x).unwrap();
    for start in ["\x1b]2;", "\x1bPq", "\x1b_", "\x1b^", "\x1bX", "\x1b["] {
        let mut p = Parser::new_with_callbacks(n(24), n(80), 100, T::default());
        p.process(start.as_bytes());
        let before = rss();
        let chunk = if start == "\x1b[" {
            vec![b';'; 8192]
        } else {
            vec![b'a'; 8192]
        };
        for _ in 0..8192 {
            p.process(&chunk);
        }
        eprintln!(
            "{start:?}: {} KB grown after 64 MB",
            rss() as i64 - before as i64
        );
        p.process(b"\x07");
        eprintln!("title {}", p.callbacks().0);
    }
}
