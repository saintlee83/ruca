use super::{Block, begins_block, block, moved};

fn blocks(text: &str) -> Vec<Block> {
    let starts = text.match_indices('\n').map(|(at, _)| at + 1);
    let lines = (1..).zip([0].into_iter().chain(starts));
    let blocks = lines.filter_map(|(line, start)| {
        let found = block(&text[start..], line);
        assert_eq!(begins_block(&text[start..]), found.is_some());
        found
    });
    blocks.collect()
}

#[test]
fn blocks_nest_by_indentation_and_leave_the_blank_lines_after_them_visible() {
    let code = "fn a() {\n    if b {\n        c();\n\n        d();\n    }\n}\n\nfn e() {}\n";
    assert_eq!(blocks(code), [[1, 6], [2, 5]]);
    let python = "class A:\n  def b():\n    pass\n\n  def c():\n    pass\n\n\nd = 1";
    assert_eq!(blocks(python), [[1, 6], [2, 3], [5, 6]]);
    // A line may close several blocks, and the first line may be indented most.
    assert_eq!(blocks("    a\n  b\n    c\n      d\ne"), [[2, 4], [3, 4]]);
}

#[test]
fn a_tab_reaches_the_next_stop_and_the_file_may_end_inside_a_block() {
    // Two spaces and a tab, one tab, and four spaces are all one level.
    assert_eq!(blocks("a:\n  \tb\n\tc\n    d"), [[1, 4]]);
    assert_eq!(blocks("a:\n\tb:\n\t\tc"), [[1, 3], [2, 3]]);
    assert_eq!(blocks("a:\n  b\n  \n\n"), [[1, 2]]);
    assert!(blocks("").is_empty());
    assert!(blocks("\n\n  \n").is_empty());
    assert!(blocks("a\nb").is_empty());
}

#[test]
fn an_edit_moves_the_blocks_around_it_and_drops_the_one_it_reaches_into() {
    let old = "x\na {\n  b\n}\ny {\n  z\n}\n";
    let at = |new: &str| moved(old, new, [[2, 3], [5, 6]].into_iter());
    assert_eq!(at(&format!("new\nlines\n{old}")), [[4, 5], [7, 8]]);
    assert_eq!(at(&old[2..]), [[1, 2], [4, 5]]);
    // The kept line itself can change, or be cut in two before its end.
    assert_eq!(at(&old.replace("a {", "long {")), [[2, 3], [5, 6]]);
    assert_eq!(at(&old.replace("a {", "a\n{")), [[3, 4], [6, 7]]);
    // Its newline and everything after belong to the hidden text.
    assert_eq!(at(&old.replace("a {\n", "a {")), [[4, 5]]);
    assert_eq!(at(&old.replace("a {\n", "a {\n\n")), [[6, 7]]);
    assert_eq!(at(&old.replace("  b", "  bb")), [[5, 6]]);
    assert_eq!(at(&old.replace("  b\n", "  b")), [[4, 5]]);
    assert_eq!(at(&old.replace("}\ny", "}\n\ny")), [[2, 3], [6, 7]]);
    assert!(at("").is_empty());
}
