use super::*;
use std::collections::HashSet;

#[test]
fn only_sounds_with_a_volume_slider_can_be_muted_by_the_saved_preset_volume() {
    for windows in [false, true] {
        assert!(!volume_control("system", windows));
        assert!(!volume_control("none", windows));
        assert!(volume_control("ding", windows));
    }
    assert!(!volume_control(r"C:\Sounds\ding.wav", true));
    assert!(volume_control("/home/test/alert.wav", false));
}

#[test]
fn each_preset_is_a_distinct_short_pcm_cue_with_silent_edges_and_local_gain() {
    let mut seen = HashSet::new();
    for &(id, name, _) in PRESETS {
        assert_eq!(title(id), name);
        let bytes = wave(id, 100).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        let n = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(n + 8, bytes.len());
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize,
            bytes.len() - 44
        );
        assert!(bytes.len() < 48_044 && bytes[44..].iter().any(|v| *v != 0));
        assert_eq!(&bytes[44..46], &[0, 0]);
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
        assert!(wave(id, 0).unwrap()[44..].iter().all(|v| *v == 0));
        assert_eq!(wave(id, 255).unwrap(), bytes);
        let peak = |data: &[u8]| {
            data[44..]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
                .max()
                .unwrap()
        };
        assert!(peak(&wave(id, 25).unwrap()) < peak(&bytes));
        assert!(seen.insert(bytes));
    }
    for sound in ["system", "none", "alert.wav"] {
        assert!(wave(sound, 100).is_none());
    }
    assert_eq!(title("/a/b/custom.wav"), "Custom · custom.wav");
}
