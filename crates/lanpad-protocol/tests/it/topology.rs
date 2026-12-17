use std::str::FromStr as _;

use lanpad_protocol::topology::{BarrierTrigger, Edge, EdgeBarrier, EdgeBarrierConfig, Rect};

#[test]
fn edge_parse_display_and_opposite() {
    assert_eq!(Edge::from_str("TOP"), Ok(Edge::Top));
    assert_eq!(Edge::from_str(" bottom "), Ok(Edge::Bottom));
    assert_eq!(Edge::from_str("left"), Ok(Edge::Left));
    assert_eq!(Edge::from_str("right"), Ok(Edge::Right));

    assert_eq!(Edge::Top.opposite(), Edge::Bottom);
    assert_eq!(Edge::Bottom.opposite(), Edge::Top);
    assert_eq!(Edge::Left.opposite(), Edge::Right);
    assert_eq!(Edge::Right.opposite(), Edge::Left);

    assert_eq!(Edge::Top.to_string(), "top");
    assert_eq!(Edge::Bottom.to_string(), "bottom");
    assert_eq!(Edge::Left.to_string(), "left");
    assert_eq!(Edge::Right.to_string(), "right");

    let err = Edge::from_str("diagonal");
    assert_eq!(
        err.err().map(|e| e.to_string()),
        Some(String::from(
            "invalid edge 'diagonal'; expected top, bottom, left, or right"
        ))
    );
}

#[test]
fn rect_projects_and_inverts_all_edges() {
    let rect = Rect {
        x: 100.0,
        y: 200.0,
        width: 1000.0,
        height: 500.0,
    };

    let mid = rect.edge_to_norm(Edge::Top, 600.0, 200.0);
    assert_eq!(mid, 32768);
    let top_entry = rect.norm_to_entry_point(Edge::Top, mid, 6.0);
    assert!((top_entry.0 - 600.0).abs() < 1.0);
    assert!((top_entry.1 - 206.0).abs() < f64::EPSILON);

    let bottom_entry = rect.norm_to_entry_point(Edge::Bottom, u16::MAX, 8.0);
    assert!((bottom_entry.0 - 1100.0).abs() < f64::EPSILON);
    assert!((bottom_entry.1 - 692.0).abs() < f64::EPSILON);

    let left_mid = rect.edge_to_norm(Edge::Left, 100.0, 450.0);
    assert_eq!(left_mid, 32768);
    let left_entry = rect.norm_to_entry_point(Edge::Left, left_mid, 5.0);
    assert!((left_entry.0 - 105.0).abs() < f64::EPSILON);
    assert!((left_entry.1 - 450.0).abs() < 1.0);

    let right_entry = rect.norm_to_entry_point(Edge::Right, 0, 5.0);
    assert!((right_entry.0 - 1095.0).abs() < f64::EPSILON);
    assert!((right_entry.1 - 200.0).abs() < f64::EPSILON);

    let zero_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    assert_eq!(zero_rect.edge_to_norm(Edge::Top, 10.0, 0.0), 32768);
    assert_eq!(zero_rect.edge_to_norm(Edge::Left, 0.0, 10.0), 32768);
}

#[test]
fn edge_barrier_requires_push_threshold_and_ignores_multifinger_swipes() {
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        width: 1512.0,
        height: 982.0,
    };
    let mut barrier = EdgeBarrier::new(EdgeBarrierConfig {
        shared_edge: Edge::Top,
        push_threshold: 20.0,
        edge_epsilon: 1.5,
    });
    assert_eq!(barrier.config().shared_edge, Edge::Top);

    assert_eq!(
        barrier.update(bounds, 500.0, 10.0, 0.0, -30.0, Some(1)),
        BarrierTrigger::Stay
    );
    assert_eq!(
        barrier.update(bounds, 500.0, 0.5, 0.0, -12.0, Some(1)),
        BarrierTrigger::Stay
    );
    assert_eq!(
        barrier.update(bounds, 500.0, 0.5, 0.0, -12.0, Some(3)),
        BarrierTrigger::Stay
    );
    assert_eq!(
        barrier.update(bounds, 500.0, 0.5, 0.0, -12.0, Some(1)),
        BarrierTrigger::Stay
    );

    let crossed = barrier.update(bounds, 756.0, 0.5, 0.0, -10.0, None);
    assert!(matches!(
        crossed,
        BarrierTrigger::Cross {
            edge: Edge::Top,
            edge_pos: 32767..=32769
        }
    ));

    barrier.reset();
    let bottom = EdgeBarrier::new(EdgeBarrierConfig {
        shared_edge: Edge::Bottom,
        push_threshold: 5.0,
        edge_epsilon: 1.5,
    });
    let mut bottom_mut = bottom;
    assert!(matches!(
        bottom_mut.update(bounds, 756.0, 981.0, 0.0, 6.0, None),
        BarrierTrigger::Cross {
            edge: Edge::Bottom,
            edge_pos: _,
        }
    ));

    let mut left_barrier = EdgeBarrier::new(EdgeBarrierConfig {
        shared_edge: Edge::Left,
        push_threshold: 5.0,
        edge_epsilon: 1.5,
    });
    assert!(matches!(
        left_barrier.update(bounds, 0.5, 491.0, -6.0, 0.0, None),
        BarrierTrigger::Cross {
            edge: Edge::Left,
            edge_pos: _,
        }
    ));

    let mut right_barrier = EdgeBarrier::new(EdgeBarrierConfig {
        shared_edge: Edge::Right,
        push_threshold: 5.0,
        edge_epsilon: 1.5,
    });
    assert!(matches!(
        right_barrier.update(bounds, 1511.0, 491.0, 6.0, 0.0, None),
        BarrierTrigger::Cross {
            edge: Edge::Right,
            edge_pos: _,
        }
    ));
}
