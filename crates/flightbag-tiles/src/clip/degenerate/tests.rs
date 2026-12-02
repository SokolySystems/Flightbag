use super::*;

#[test]
fn an_out_and_back_in_a_ring_is_removed() {
    let ring = vec![(0, 0), (10, 0), (40, 0), (10, 0), (10, 10), (0, 10)];
    assert_eq!(clean_ring(ring), vec![(0, 0), (10, 0), (10, 10), (0, 10)]);
}

#[test]
fn repeats_and_points_on_an_edge_leave_a_ring() {
    let ring = vec![(0, 0), (0, 0), (5, 0), (10, 0), (10, 10), (0, 10)];
    assert_eq!(clean_ring(ring), vec![(0, 0), (10, 0), (10, 10), (0, 10)]);
}

#[test]
fn a_ring_folded_flat_collapses() {
    assert!(clean_ring(vec![(0, 0), (20, 5), (40, 10), (20, 5)]).len() < 3);
}

#[test]
fn a_line_running_out_and_back_loses_the_detour() {
    let line = vec![(0, 0), (10, 0), (10, 30), (10, 0), (20, 0)];
    assert_eq!(clean_line(line), vec![(0, 0), (20, 0)]);
}

#[test]
fn a_line_that_is_only_out_and_back_shrinks_to_its_start() {
    assert_eq!(clean_line(vec![(5, 5), (50, 5), (5, 5)]), vec![(5, 5)]);
}

#[test]
fn a_line_with_real_corners_is_kept() {
    let line = vec![(0, 0), (10, 0), (10, 10), (9, 0)];
    assert_eq!(clean_line(line.clone()), line);
}
