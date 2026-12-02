//! Removes vertices that carry no shape once coordinates are whole tile units: repeated points,
//! points on a straight edge, and turns straight back. Simplifying, clipping to the tile buffer
//! and rounding can fold a thin feature into a segment drawn there and back, which renders as
//! a stray line.

type Pt = (i32, i32);

/// Whether `b`, between `a` and `c`, adds nothing: a repeat, or a point on the line through
/// its neighbours, whether the path carries on through it or turns straight back.
fn is_degenerate(a: Pt, b: Pt, c: Pt) -> bool {
    if a == b || b == c {
        return true;
    }
    let (ux, uy) = (i64::from(b.0 - a.0), i64::from(b.1 - a.1));
    let (vx, vy) = (i64::from(c.0 - b.0), i64::from(c.1 - b.1));
    ux * vy - uy * vx == 0
}

/// Closed `ring` without degenerate vertices; fewer than 3 left means the ring encloses nothing.
pub(super) fn clean_ring(ring: Vec<Pt>) -> Vec<Pt> {
    let mut pts = ring;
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

/// Open `line` without repeats or degenerate interior vertices; a line that only runs out and
/// back shrinks to a single point.
pub(super) fn clean_line(line: Vec<Pt>) -> Vec<Pt> {
    let mut pts = line;
    pts.dedup();
    let mut i = 1;
    while i + 1 < pts.len() {
        match (
            pts.get(i - 1).copied(),
            pts.get(i).copied(),
            pts.get(i + 1).copied(),
        ) {
            (Some(a), Some(b), Some(c)) if is_degenerate(a, b, c) => {
                pts.remove(i);
                if a == c {
                    // Back where it started: the return leg's end repeats `a`.
                    pts.remove(i);
                }
                // The vertex before may have become degenerate in turn.
                i = i.saturating_sub(1).max(1);
            }
            _ => i += 1,
        }
    }
    pts
}

/// `lines` without degenerate vertices, dropping any that shrink to a point.
pub(super) fn clean_lines(lines: Vec<Vec<Pt>>) -> Vec<Vec<Pt>> {
    lines
        .into_iter()
        .map(clean_line)
        .filter(|line| line.len() >= 2)
        .collect()
}

#[cfg(test)]
mod tests;
