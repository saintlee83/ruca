use super::*;

#[test]
fn a_place_stays_at_its_text_while_other_text_changes() {
    for (old, place, new, after) in [
        ("ab|cd", 2..2, "ab|cd", Some(2..2)),
        ("abcd", 2..2, "xabcd", Some(3..3)),
        ("abcd", 2..2, "bcd", Some(1..1)),
        ("abcd", 2..2, "acd", Some(1..1)),
        ("abcd", 2..2, "abcdx", Some(2..2)),
        ("abcd", 2..2, "abd", Some(2..2)),
        // Typed at the place, it comes behind it.
        ("abcd", 2..2, "abxycd", Some(2..2)),
        ("abcd", 4..4, "abcdx", Some(4..4)),
        ("", 0..0, "x", Some(0..0)),
        // Around it.
        ("abcd", 2..2, "axd", None),
        ("abcd", 2..2, "", None),
        // A selection the picture takes the place of.
        ("abcd", 1..3, "xabcd", Some(2..4)),
        ("abcd", 1..3, "abcdx", Some(1..3)),
        ("abcd", 1..3, "axd", Some(1..1)),
        ("abcd", 1..3, "ad", Some(1..1)),
        ("abcd", 1..3, "ax", None),
        // The last syllable changes while it is typed. Both begin with the same bytes.
        ("하각", 3..3, "하간", Some(3..3)),
        ("각나", 3..3, "간나", Some(3..3)),
    ] {
        let found = follow(place.clone(), old, new);
        assert_eq!(found, after, "{old:?} {place:?} {new:?}");
    }
}

#[test]
fn a_link_is_the_way_from_the_note_to_the_picture() {
    for (folder, file, expected) in [
        ("", "a.png", "a.png"),
        ("docs", "docs/a (1).png", "a%20%281%29.png"),
        ("docs/deep", "img/한.png", "../../img/%ED%95%9C.png"),
        ("docs", "docs/img/a#b?.png", "img/a%23b%3F.png"),
        ("a/b", "a/c/b.png", "../c/b.png"),
    ] {
        let link = link(Path::new(folder), Path::new(file));
        assert_eq!(link, format!("![]({expected})"));
    }
}

/// Finder stores a Korean name in its letters. Git has it as it is typed.
#[cfg(target_os = "macos")]
#[test]
fn a_link_has_a_korean_name_as_git_has_it() {
    let file: String = "메모/그림.png".nfd().collect();
    let link = link(Path::new("메모"), Path::new(&file));
    assert_eq!(link, "![](%EA%B7%B8%EB%A6%BC.png)");
}
