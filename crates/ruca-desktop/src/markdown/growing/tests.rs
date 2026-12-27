use super::*;
use crate::markdown::{
    page::{Page, Site},
    search_text,
};
use eframe::egui;

const REPLY: &str =
    "Fixed the **parser** in `src/lib.rs`, see [the notes](https://a.test/x_(y)?a=1).

## What changed

1. **한글**은 *이제* 잘린다, `a * b` 도.
2. ~~Old~~ new: snake_case_name, 2 * 3 * 4, ~5 min and ~10 min.
   - nested ![a picture](https://a.test/p.png) here
   - [ ] open, [x] and \\*not bold\\*

```rust
fn main() {
    let a = \"``` is no end\"; // [link](x)
    println!(\"**{a}**\");
}
```

| Name | **Value** |
|------|:-----:|
| one  | `1`   |
| two  | *2*   |

> A quote with **bold**
> and a second line
>
> ```text
> in a quote
> ```

Title line
- after it a list

***

Last __words__ of ***it***, done.";

/// Definitions, notes and HTML, which all can change what came before.
const JOINED: &str = "See [the docs] and a note[^1], <b>bold</b>.

<details>
<summary>More</summary>

Inside **it**

- one

</details>

Term
: What it is

[the docs]: https://a.test/docs

[^1]: The note.

After [the docs] again.";

fn cuts(text: &str) -> impl Iterator<Item = &str> {
    let ends = text.char_indices().map(|(at, _)| at);
    ends.chain([text.len()]).map(|end| &text[..end])
}

#[test]
fn block_by_block_it_reads_as_the_whole_does_wherever_a_part_ends() {
    for text in [REPLY, JOINED] {
        for step in [1, 7, 40] {
            for open in [true, false] {
                let mut growing = Growing::default();
                for part in cuts(text).step_by(step).chain([text]) {
                    growing.update(part, open);
                    let whole = shown(part, open);
                    let whole = plain_events(&whole);
                    let whole: Vec<_> = whole.iter().map(|(event, _)| event).collect();
                    let blocks: Vec<_> = growing.blocks.iter().flat_map(Block::events).collect();
                    assert_eq!(blocks, whole, "{open} {step} {part:?}");
                }
            }
        }
    }
    // It can also be another text, or a shorter one.
    let mut growing = Growing::default();
    for part in [
        REPLY,
        "One\n\nTwo\n\nThree",
        JOINED,
        "One\n\nTwo\n\nThree\n\nFour",
        "",
    ] {
        growing.update(part, false);
        let blocks: Vec<_> = growing.blocks.iter().flat_map(Block::events).collect();
        let whole = plain_events(part);
        assert_eq!(
            blocks,
            whole.iter().map(|(event, _)| event).collect::<Vec<_>>()
        );
    }
}

#[test]
fn only_the_last_blocks_are_read_again() {
    let mut growing = Growing::default();
    let text = "A paragraph.\n\n".repeat(500);
    growing.update(&text, true);
    assert_eq!(growing.settled(true), 498);
    growing.update(&format!("{text}And"), true);
    assert_eq!(
        (growing.blocks.len(), growing.starts[500]),
        (501, text.len())
    );
    assert_eq!(growing.settled(true), 499);
    // A tag of HTML can hold all that follows.
    growing.update(&format!("{text}And <b>more"), true);
    assert_eq!(growing.settled(true), 0);
}

#[test]
fn nothing_that_was_shown_is_taken_back() {
    let all = search_text(REPLY, false);
    let mut before = String::new();
    for part in cuts(REPLY) {
        let now = search_text(&calm(part), false);
        let now = now.trim_end();
        assert!(all.starts_with(now), "{part:?} is shown as {now:?}");
        assert!(
            now.starts_with(before.trim_end()),
            "{part:?}: {before:?} became {now:?}"
        );
        before = now.to_owned();
    }
    assert_eq!(before, all.trim_end());
}

#[test]
fn what_is_not_decided_yet_waits_and_what_has_begun_is_closed() {
    for (text, shown) in [
        ("", ""),
        ("Hello", "Hello"),
        ("A **bo", "A **bo**"),
        ("A **bold*", "A **bold**"),
        ("A **bold and *both", "A **bold and *both***"),
        ("**굵게**는", "**굵게**는"),
        ("a `co", "a `co`"),
        ("a ``co`", "a ``co``"),
        ("a **`co", "a **`co`**"),
        ("A **bold ", "A **bold**"),
        ("A **", "A "),
        ("A **`", "A "),
        ("A **[", "A "),
        ("*a \\*", "*a \\**"),
        ("a `b\n ", "a `b`"),
        ("2 * 3", "2 * 3"),
        ("2*3", "2*3"),
        ("a_b", "a_b"),
        ("~5 min", "~5 min"),
        ("see [the", "see "),
        ("see [the](http", "see "),
        ("see [the](http) no", "see [the](http) no"),
        ("see [1] no", "see [1] no"),
        ("see ![pic](x", "see "),
        ("see !", "see "),
        ("see! And", "see! And"),
        ("a &nbs", "a "),
        ("a & b", "a & b"),
        ("AT&T it", "AT&T it"),
        ("a <b", "a "),
        ("a < b", "a < b"),
        ("Text\n-", "Text\n"),
        ("Text\n---", "Text\n"),
        ("Text\n\n- ", "Text\n\n"),
        ("Text\n\n- [ ", "Text\n\n"),
        ("Text\n\n12", "Text\n\n"),
        ("Text\n\n12 apples", "Text\n\n12 apples"),
        ("Text\n\n##", "Text\n\n"),
        ("Text\n\n| a | b |", "Text\n\n"),
        ("Text\n\n| a | b |\n|--", "Text\n\n"),
        ("| a |\n|---|\n", "| a |\n|---|\n"),
        ("| a |\n|---|\n| **b", "| a |\n|---|\n| **b**"),
        ("Text\n\n```ru", "Text\n\n"),
        ("```rust\nlet a = \"**", "```rust\nlet a = \"**"),
        ("```rust\nlet\n``", "```rust\nlet\n"),
        ("- a\n\n  ```\n  x\n  ``", "- a\n\n  ```\n  x\n"),
        ("```\nx\n```\n**a", "```\nx\n```\n**a**"),
        ("- one\n- 2", "- one\n"),
        ("> 1. -", ""),
        ("- one\n- 2 more", "- one\n- 2 more"),
        ("2**10 and f(**all", "2**10 and f(**all**"),
        ("- one\n- **two", "- one\n- **two**"),
        ("- *one\n- two", "- *one\n- two"),
        ("end\\", "end"),
    ] {
        assert_eq!(calm(text), shown, "{text:?}");
    }
    // A bracket or a sign that never closes does not hold back the text for ever.
    for sign in ["[", "<a "] {
        let long = format!("{sign}{}", "word ".repeat(LONG / 4));
        assert_eq!(calm(&long).trim_end(), long.trim_end());
    }
    // Nor is all of a long text looked through for each bracket.
    let far = "a".repeat(LONG);
    assert_eq!(link(&format!("[{far}](x)")), None);
    assert_eq!(link(&format!("[a]({far})")), None);
}

/// The texts that are painted in the window, with their places, and the room that all takes.
type Drawn = (Vec<(String, egui::Pos2)>, egui::Vec2, Vec<egui::Id>);

/// Draws with the view at `top`. `skip`: whether blocks out of it are left out.
fn draw(ctx: &egui::Context, growing: Result<&mut Growing, &str>, top: f32, skip: bool) -> Drawn {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500., 300.),
        )),
        ..Default::default()
    };
    let mut size = egui::Vec2::ZERO;
    let mut growing = Some(growing);
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let page = Page {
                id: egui::Id::new("page"),
                site: Site::Chat,
                first: 0,
                unfold: false,
            };
            let place = ui.max_rect().translate(egui::vec2(0., -top));
            let clip = ui.ctx().screen_rect();
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(place));
            let ui = &mut ui;
            let cache = &mut egui_commonmark::CommonMarkCache::default();
            size = match growing.take().expect("one pass") {
                Ok(growing) => {
                    let mut skips = |_: &Block, rect| skip && !clip.intersects(rect);
                    page.show_blocks(ui, cache, &mut growing.blocks, &mut skips)
                }
                Err(text) => page.show(ui, cache, text).0,
            }
            .rect
            .size();
        });
    });
    let clip = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500., 300.));
    let texts = output.shapes.iter().filter_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else {
            return None;
        };
        let seen = shape.shape.visual_bounding_rect().intersects(clip);
        (seen && !text.galley.text().trim().is_empty())
            .then(|| (text.galley.text().to_owned(), text.pos))
    });
    let texts = texts.collect();
    let ids = ctx.viewport(|v| {
        let all = v
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(_, widgets)| widgets);
        let seen = all.filter(|widget| widget.rect.intersects(clip) && widget.rect.height() < 200.);
        seen.map(|widget| widget.id).collect()
    });
    (texts, size, ids)
}

#[test]
fn what_is_out_of_sight_is_left_out_and_nothing_moves() {
    let without_picture = REPLY.replace("![a picture](https://a.test/p.png)", "it");
    let text = [without_picture.as_str(), JOINED].join("\n\n").repeat(4);
    let ctx = egui::Context::default();
    ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(1).unwrap());
    // The columns of a table find their width in the second frame.
    for _ in 0..3 {
        draw(&ctx, Err(&text), 0., false);
    }
    let mut growing = Growing::default();
    growing.update(&text, false);
    let whole = draw(&ctx, Err(&text), 0., false).1;
    assert!(whole.y > 2000., "{whole}");
    draw(&ctx, Ok(&mut growing), 0., false);
    let mut left_out = 0;
    for step in 0..60 {
        let top = step as f32 * whole.y / 60.;
        let all = draw(&ctx, Err(&text), top, false);
        let some = draw(&ctx, Ok(&mut growing), top, true);
        assert!(all == some, "at {top}: {all:?}\nand {some:?}");
        left_out += usize::from(all.0.len() < 60);
    }
    assert!(left_out > 50);
    // Another width needs all of it anew.
    let mut skipped = 0;
    ctx.set_pixels_per_point(1.5);
    for expected in [true, false] {
        let mut skips = |_: &Block, _| {
            skipped += 1;
            true
        };
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let page = Page {
                    id: egui::Id::new("page"),
                    site: Site::Chat,
                    first: 0,
                    unfold: false,
                };
                let cache = &mut egui_commonmark::CommonMarkCache::default();
                page.show_blocks(ui, cache, &mut growing.blocks, &mut skips);
            });
        });
        assert_eq!(skipped == 0, expected);
    }
}
