use super::*;

pub(super) fn sample(roots: &[(Uuid, u32)]) -> io::Result<BTreeMap<Uuid, u32>> {
    crate::resources::children::with_children(|lookup| count_tree(roots, lookup))
}
