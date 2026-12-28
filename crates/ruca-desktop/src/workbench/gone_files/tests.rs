use super::super::tab_flow_tests::split;
use egui_kittest::kittest::Queryable;
use std::io;
use std::time::{Duration, Instant};

type Window = egui_kittest::Harness<'static, super::Desktop>;

/// The names struck through in the last frame.
fn struck(h: &Window) -> Vec<String> {
    fn look(shape: &super::egui::Shape, out: &mut Vec<String>) {
        match shape {
            super::egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| look(shape, out)),
            super::egui::Shape::Text(text) => {
                let job = &text.galley.job;
                if job
                    .sections
                    .iter()
                    .any(|s| !s.format.strikethrough.is_empty())
                {
                    out.push(job.text.clone());
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    for clipped in &h.output().shapes {
        look(&clipped.shape, &mut out);
    }
    out
}

fn wait(h: &mut Window, names: &[&str]) {
    let until = Instant::now() + Duration::from_secs(90);
    while struck(h) != names {
        assert!(Instant::now() < until, "{:?}", struck(h));
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
}

#[test]
fn a_file_that_is_gone_is_struck_through_without_a_look_in_each_frame() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let ctx = h.ctx.clone();
    let until = Instant::now() + Duration::from_secs(90);
    while h.state().gone_files.looking.is_some() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    std::fs::remove_file(path.join("two.txt"))?;
    for _ in 0..10 {
        h.step();
        assert!(h.state().gone_files.looking.is_none());
    }
    assert!(struck(&h).is_empty());
    // The same as when the disk is seen to change.
    h.state_mut().read_again(&ctx);
    wait(&mut h, &["two.txt"]);
    std::fs::write(path.join("two.txt"), "back")?;
    h.state_mut().read_again(&ctx);
    wait(&mut h, &[]);

    // A disk that does not answer says nothing about its files, and is asked again.
    for there in [false, true] {
        if there {
            std::fs::write(path.join("two.txt"), "back")?;
        } else {
            std::fs::remove_file(path.join("two.txt"))?;
            h.state_mut().read_again(&ctx);
            wait(&mut h, &["two.txt"]);
        }
        let silent = super::reach::no_answer(&path);
        let known = &mut h.state_mut().gone_files;
        known.looking = Some(super::Job::start(&ctx, || Err(silent)));
        let until = Instant::now() + Duration::from_secs(90);
        while h.state().gone_files.looking.is_some() {
            assert!(Instant::now() < until);
            assert_eq!(struck(&h), ["two.txt"]);
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        wait(&mut h, if there { &[] } else { &["two.txt"] });
    }

    // A tab that is new is looked at too.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.insert_in_group(super::Tab::Image("never.png".into()), false, None);
    wait(&mut h, &["never.png"]);
    h.get_by_label("Close never.png").click();
    wait(&mut h, &[]);

    // What was found is of the workspace it was found in.
    h.state_mut().gone_files.gone.insert("one.txt".into());
    h.state_mut().gone_files.asked.0 = "elsewhere".into();
    h.step();
    assert!(struck(&h).is_empty());
    Ok(())
}
