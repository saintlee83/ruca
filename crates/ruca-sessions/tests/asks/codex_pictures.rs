//! What Codex says of pictures while its turn runs over the app-server.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

#[test]
fn a_picture_codex_makes_is_kept_with_its_step_and_one_it_opens_is_named() -> io::Result<()> {
    alone(
        "pictures::a_picture_codex_makes_is_kept_with_its_step_and_one_it_opens_is_named",
        |f| {
            let mut png = io::Cursor::new(vec![]);
            image::RgbImage::new(8, 6)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            fs::write(f.dir.join("made.b64"), STANDARD.encode(png.get_ref()))?;
            f.send("picture")?;
            f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                let step = turn.steps.last();
                Ok(step.and_then(|step| (step.action == "Generating image…").then_some(())))
            })?;
            fs::write(f.dir.join("drawn"), "")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed", "{turn:?}");
            let [made, opened, helper] = &turn.steps[..] else {
                panic!("{turn:?}")
            };
            assert_eq!(made.action, "Generated image");
            assert!(made.started_ms.is_some() && made.ended_ms.is_some());
            let chats = f.chats()?;
            let (_, _, kept) = chats.attachment_preview(f.id, made.image.unwrap(), u64::MAX)?;
            assert_eq!(&kept, png.get_ref());
            assert_eq!(opened.action, "Viewed image");
            assert_eq!(opened.viewed.as_deref(), Some("/work/a b.png"));
            // A subagent's picture is kept as well.
            let inner = &helper.agent.as_ref().unwrap().steps[0];
            assert_eq!(inner.action, "Generated image");
            let (_, _, kept) = chats.attachment_preview(f.id, inner.image.unwrap(), u64::MAX)?;
            assert_eq!(&kept, png.get_ref());
            assert_eq!(chats.attachments(f.id)?.len(), 2);
            Ok(())
        },
    )
}
