use super::*;
use crate::image_decode::fixtures::{self, BLUE, RED};
use image::ImageFormat::*;

fn read(bytes: &[u8], vector: bool, count: usize) -> io::Result<Vec<Frame>> {
    let mut frames = vec![];
    stream(
        bytes,
        vector,
        |_| true,
        |frame| {
            frames.push(frame);
            frames.len() < count
        },
    )?;
    Ok(frames)
}

#[test]
fn static_rasters_and_svg_keep_natural_dimensions_and_can_be_copied() -> io::Result<()> {
    for format in [Png, Jpeg, Bmp, Ico, Tiff, Gif, WebP] {
        let bytes = fixtures::raster(format, 4, 3);
        let frames = read(&bytes, false, 4)?;
        assert_eq!(frames.len(), 1, "{format:?}");
        assert_eq!(frames[0].pixels.size, [4, 3]);
        assert!(frames[0].pixels.pixels[0].r() >= 249);
    }
    let svg = read(fixtures::SVG, true, 1)?;
    assert_eq!(svg[0].pixels.size, [4, 3]);
    assert_eq!(svg[0].pixels.pixels[0].to_array(), RED);
    Ok(())
}

#[test]
fn animated_formats_produce_complete_timed_canvases_and_stop_when_requested() -> io::Result<()> {
    for bytes in [fixtures::gif(), fixtures::webp(0, 2)] {
        let frames = read(&bytes, false, 5)?;
        assert_eq!(frames.len(), 5);
        for (i, frame) in frames.into_iter().enumerate() {
            assert_eq!(frame.delay, Some(Duration::from_millis(50)));
            assert_eq!(frame.pixels.size, [2, 2]);
            assert!(
                frame
                    .pixels
                    .pixels
                    .iter()
                    .all(|p| p.to_array() == [RED, BLUE][i % 2])
            );
        }
    }
    assert_eq!(read(&fixtures::webp(1, 2), false, 8)?.len(), 2);
    Ok(())
}

#[test]
fn webp_checks_the_whole_input_before_static_or_animated_decode() -> io::Result<()> {
    for mut bytes in [fixtures::raster(WebP, 4, 3), fixtures::webp(0, 2)] {
        validate_webp(&bytes)?;
        bytes.extend_from_slice(b"trailing");
        assert!(validate_webp(&bytes).is_err());
        assert!(decode(&bytes).is_err());
        assert!(stream(&bytes, false, |_| true, |_| panic!("unexpected frame")).is_err());
    }
    Ok(())
}

#[test]
fn large_animations_wait_for_presentation_before_producing_another_frame() {
    let bytes = fixtures::webp(0, 5000);
    let play = Playback::start(false, move || Ok(bytes));
    let wait = Duration::from_secs(8);
    let first = play.frames.recv_timeout(wait).unwrap().unwrap();
    assert_eq!(first.pixels.pixels[0].to_array(), RED);
    assert!(matches!(
        play.frames.recv_timeout(Duration::from_millis(20)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    play.advance.as_ref().unwrap().send(()).unwrap();
    let second = play.frames.recv_timeout(wait).unwrap().unwrap();
    assert_eq!(second.pixels.pixels[0].to_array(), BLUE);
    drop(play);
}

#[test]
fn corrupt_or_oversized_images_cannot_allocate_a_canvas() {
    let mut gif = fixtures::gif();
    gif[6..10].fill(255);
    let mut webp = fixtures::webp(0, 2);
    webp[24..27].copy_from_slice(&[0xff, 0x3f, 0]);
    let mut frame = fixtures::webp(0, 2);
    let at = frame.windows(4).position(|v| v == b"ANMF").unwrap() + 8;
    frame[at + 6..at + 9].fill(255);
    let mut short = fixtures::webp(0, 2);
    short.truncate(56);
    for bytes in [
        gif,
        webp,
        frame,
        short,
        fixtures::raster(Png, 8193, 1),
        b"not an image".to_vec(),
    ] {
        assert!(read(&bytes, false, 1).is_err());
    }
    assert!(
        read(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="8192"/>"#,
            true,
            1
        )
        .is_err()
    );
    assert!(read(b"not an svg", true, 1).is_err());
}

#[test]
fn a_small_frame_patch_still_pays_for_the_whole_composited_canvas() -> io::Result<()> {
    let mut gif = fixtures::gif();
    gif[6..8].copy_from_slice(&1024u16.to_le_bytes());
    gif[8..10].copy_from_slice(&1024u16.to_le_bytes());
    let control = gif
        .windows(3)
        .position(|bytes| bytes == [0x21, 0xf9, 4])
        .unwrap();
    gif[control + 4..control + 6].copy_from_slice(&2u16.to_le_bytes());
    let mut webp = fixtures::webp(0, 2);
    webp[24..30].copy_from_slice(&[255, 3, 0, 255, 3, 0]);
    let frame = webp.windows(4).position(|bytes| bytes == b"ANMF").unwrap() + 8;
    webp[frame + 12..frame + 15].copy_from_slice(&[11, 0, 0]);
    for bytes in [gif, webp] {
        // Each frame carries only 2 × 2 new pixels, but both the editor
        // and Markdown upload a fresh 1024 × 1024 composited texture.
        let emitted = read(&bytes, false, 1)?;
        assert_eq!(emitted[0].pixels.size, [1024, 1024]);
        assert_eq!(emitted[0].delay, Some(Duration::from_micros(31_250)));
    }
    Ok(())
}

#[test]
fn frame_budget_preserves_slower_timings_and_tiny_frame_defaults() {
    let ms = Duration::from_millis;
    let largest = 4096 * 4096;
    assert_eq!(frame_delay(ms(11), 4), ms(11));
    assert_eq!(frame_delay(ms(0), 4), ms(100));
    assert_eq!(frame_delay(ms(11), largest), ms(500));
    assert_eq!(frame_delay(ms(0), largest), ms(500));
    assert_eq!(frame_delay(ms(750), largest), ms(750));
}

#[test]
fn animated_containers_pay_for_all_encoded_bytes_only_at_loop_boundaries() -> io::Result<()> {
    assert_eq!(loop_interval(128), Duration::from_millis(100));
    assert_eq!(loop_interval(16 << 20), Duration::from_millis(500));

    // Keep the 2×2 frames unchanged and give each file an ordinary metadata block.
    let mut gif = fixtures::gif();
    assert_eq!(gif.pop(), Some(0x3b));
    gif.extend_from_slice(&[0x21, 0xfe]);
    for _ in 0..16_384 {
        gif.push(255);
        gif.extend_from_slice(&[b'a'; 255]);
    }
    gif.extend_from_slice(&[0, 0x3b]);
    let mut webp = fixtures::webp(0, 2);
    webp[20] |= 4;
    webp.extend_from_slice(b"XMP ");
    webp.extend_from_slice(&(4_u32 << 20).to_le_bytes());
    webp.resize(webp.len() + (4 << 20), b' ');
    let riff = (webp.len() - 8) as u32;
    webp[4..8].copy_from_slice(&riff.to_le_bytes());
    for bytes in [gif, webp] {
        let mut waits = Vec::new();
        let mut sequence = Vec::new();
        stream(
            &bytes,
            false,
            |interval| {
                waits.push(interval);
                waits.len() < 2
            },
            |frame| {
                assert_eq!(frame.delay, Some(Duration::from_millis(50)));
                sequence.push(frame.pixels.pixels[0].to_array());
                true
            },
        )?;
        assert_eq!(sequence, [RED, BLUE, RED, BLUE]);
        assert_eq!(waits, [loop_interval(bytes.len()); 2]);
        assert!(waits[0] > Duration::from_millis(125));
    }
    Ok(())
}

#[test]
fn repeat_reuses_orientation_and_preserves_long_frame_delays() -> io::Result<()> {
    use image::{ColorType, ImageResult, metadata::Orientation};
    use std::cell::Cell;

    struct Decoder<'a>(&'a Cell<usize>);
    impl ImageDecoder for Decoder<'_> {
        fn dimensions(&self) -> (u32, u32) {
            (2, 3)
        }
        fn color_type(&self) -> ColorType {
            ColorType::Rgba8
        }
        fn orientation(&mut self) -> ImageResult<Orientation> {
            self.0.set(self.0.get() + 1);
            Ok(Orientation::Rotate90)
        }
        fn read_image(self, _: &mut [u8]) -> ImageResult<()> {
            unreachable!()
        }
        fn read_image_boxed(self: Box<Self>, _: &mut [u8]) -> ImageResult<()> {
            unreachable!()
        }
    }
    impl<'a> AnimationDecoder<'a> for Decoder<'a> {
        fn loop_count(&self) -> LoopCount {
            LoopCount::Finite(std::num::NonZeroU32::new(3).unwrap())
        }
        fn into_frames(self) -> image::Frames<'a> {
            image::Frames::new(Box::new((0..2).map(|_| {
                Ok(image::Frame::from_parts(
                    image::RgbaImage::new(2, 3),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(750, 1),
                ))
            })))
        }
    }
    let calls = Cell::new(0);
    let mut frames = 0;
    let mut waits = 0;
    animate(
        16 << 20,
        Decoder(&calls),
        || Ok(Decoder(&calls)),
        |_| {
            waits += 1;
            true
        },
        |frame| {
            frames += 1;
            assert_eq!(frame.pixels.size, [3, 2]);
            assert_eq!(frame.delay, Some(Duration::from_millis(750)));
            true
        },
    )?;
    assert_eq!((calls.get(), frames, waits), (1, 6, 2));
    Ok(())
}
