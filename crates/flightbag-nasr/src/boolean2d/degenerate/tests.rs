use super::*;

const SQUARE: [[f64; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

#[test]
fn a_zero_width_spike_is_removed() {
    // Out along the bottom edge's extension and straight back.
    let ring = [
        [0.0, 0.0],
        [1.0, 0.0],
        [1.5, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
    ];
    assert_eq!(clean_ring(&ring), SQUARE);
}

#[test]
fn a_spike_a_few_metres_wide_is_removed_with_its_base() {
    // Out 0.5° from the top-right corner and back 5 m (5e-5°) to the side.
    let ring = [
        [0.0, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [1.5, 1.0],
        [1.0, 1.000_05],
        [0.0, 1.0],
    ];
    let cleaned = clean_ring(&ring);
    assert_eq!(cleaned.len(), 4, "{cleaned:?}");
    assert!(cleaned.iter().all(|p| p[0] <= 1.0));
}

#[test]
fn repeats_and_points_on_an_edge_are_removed() {
    let ring = [
        [0.0, 0.0],
        [0.0, 0.0],
        [0.5, 0.0],
        [1.0, 0.0],
        [1.0, 0.5],
        [1.0, 1.0],
        [0.0, 1.0],
        [0.0, 0.0],
    ];
    assert_eq!(clean_ring(&ring), SQUARE);
}

#[test]
fn a_real_corner_with_a_short_arm_is_kept() {
    // A boundary turning back through 95° onto a 5 m edge: a corner, not a spike.
    let ring = [
        [0.0, 0.0],
        [0.0, 0.1],
        [-0.2, 0.1],
        [-0.199_995, 0.099_95],
        [-0.199_9, 0.0],
    ];
    assert_eq!(clean_ring(&ring), ring);
}

#[test]
fn a_point_on_the_lon_lat_chord_but_off_the_mercator_one_is_kept() {
    // Midway along a diagonal 1° chord at 65° N: straight in degrees, bent where tiles draw it.
    let ring = [[0.0, 65.0], [0.5, 65.5], [1.0, 66.0], [1.0, 65.0]];
    assert_eq!(clean_ring(&ring), ring);
}

#[test]
fn a_ring_that_is_only_a_spike_collapses() {
    let ring = [[0.0, 0.0], [1.0, 0.0], [2.0, 0.000_000_1]];
    assert!(clean_ring(&ring).len() < 3);
}
