//! Removes vertices that carry no shape from boolean-operation output rings: repeated points,
//! points on a straight edge, and zero-width spikes. Overlay and offset operations leave spikes
//! where two boundaries almost coincide; drawn as an outline, each is a stray line running out
//! and back.

/// Widest opening, in Mercator degrees (about 11 m at the equator, less towards the poles), at
/// which an out-and-back turn counts as a spike
/// rather than a real wedge of airspace.
pub(super) const SPIKE_MAX_WIDTH_DEG: f64 = 1e-4;

/// Largest sine of the angle between the two arms of an out-and-back turn (about 1.1°) for it
/// to count as a spike: a sharper limit than the width alone, so a real corner with one short
/// arm is never taken for one.
const SPIKE_MAX_SINE: f64 = 0.02;

/// Farthest a vertex may sit from the straight line through its neighbours and still be
/// dropped as collinear, in Mercator degrees (at most about 0.1 mm).
const COLLINEAR_MAX_OFFSET_DEG: f64 = 1e-9;

/// `ring` (open, `[lon, lat]`) without degenerate vertices. Removing one can expose another at
/// a neighbour, so passes repeat until a pass removes nothing.
pub(super) fn clean_ring(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut pts = ring.to_vec();
    if pts.len() >= 2 && pts.first() == pts.last() {
        pts.pop();
    }
    loop {
        let before = pts.len();
        let mut i = 0;
        while pts.len() >= 3 && i < pts.len() {
            let n = pts.len();
            let corner = (
                pts.get((i + n - 1) % n).copied(),
                pts.get(i).copied(),
                pts.get((i + 1) % n).copied(),
            );
            match corner {
                (Some(a), Some(b), Some(c)) if is_degenerate(a, b, c) => {
                    pts.remove(i);
                }
                _ => i += 1,
            }
        }
        if pts.len() == before || pts.len() < 3 {
            return pts;
        }
    }
}

/// `[lon, lat]` in degrees as Web Mercator scaled to degrees at the equator. Tiles draw edges
/// as straight Mercator segments, so a vertex on the lon/lat chord between its neighbours can
/// still bend the drawn edge; testing in Mercator drops only vertices the map cannot show.
fn mercator_deg([lon, lat]: [f64; 2]) -> [f64; 2] {
    [lon, lat.to_radians().tan().asinh().to_degrees()]
}

/// Whether `b`, between `a` and `c`, adds nothing to the ring's shape.
fn is_degenerate(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    if a == b || b == c {
        return true;
    }
    let (a, b, c) = (mercator_deg(a), mercator_deg(b), mercator_deg(c));
    let (ux, uy) = (b[0] - a[0], b[1] - a[1]);
    let (vx, vy) = (c[0] - b[0], c[1] - b[1]);
    let (lu, lv) = (ux.hypot(uy), vx.hypot(vy));
    let cross = ux * vy - uy * vx;
    if ux * vx + uy * vy < 0.0 {
        // Turning back: the opening at the shorter arm is the spike's width.
        let sine = (cross / (lu * lv)).abs();
        sine < SPIKE_MAX_SINE && lu.min(lv) * sine < SPIKE_MAX_WIDTH_DEG
    } else {
        // Carrying on: `b`'s distance from the line through `a` and `c`.
        let ac = (c[0] - a[0]).hypot(c[1] - a[1]);
        ac > 0.0 && cross.abs() / ac < COLLINEAR_MAX_OFFSET_DEG
    }
}

#[cfg(test)]
mod tests;
