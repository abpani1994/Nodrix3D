//! Evaluate an object's live modifiers on a copy of its cage: mirror first
//! (welded along the plane), then Catmull-Clark subdivision. This is what the
//! viewport shows and what every export and the command line write.

use nodrix_geometry::Mesh;

/// Apply mirror (per enabled local axis) and `subdivision` levels to `mesh`.
/// A mirror that cannot be applied is skipped and reported in `warnings`;
/// subdivision stops at the first level that fails.
pub fn evaluate(mut mesh: Mesh, mirror: [bool; 3], subdivision: u8, warnings: &mut Vec<String>) -> Mesh {
    mesh.attributes.normals = None;
    for axis in (0..3).filter(|&a| mirror[a]) {
        if let Err(e) = crate::mirror::mirror_apply(&mut mesh, axis) {
            warnings.push(format!("mirror {} skipped: {e}", ["X", "Y", "Z"][axis]));
        }
    }
    for level in 0..subdivision {
        if let Err(e) = crate::subdivide::catmull_clark(&mut mesh) {
            warnings.push(format!("subdivision stopped at level {level}: {e}"));
            break;
        }
    }
    mesh.compacted()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives;

    #[test]
    fn subdivision_multiplies_quads_by_four() {
        let mut w = Vec::new();
        let m = evaluate(primitives::cube(2.0), [false; 3], 2, &mut w);
        assert!(w.is_empty());
        assert_eq!(m.face_count(), 6 * 16);
    }
}
