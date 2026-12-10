use super::*;

const Y: f32 = TOP_MARGIN + 17.0;

fn ms(time: u64) -> Duration {
    Duration::from_millis(time)
}

fn open(island: &mut Island) {
    island.pointer_down(0.0, Y);
    island.pointer_up(0.0, Y, ms(0));
    assert_eq!(island.presentation(), Presentation::Expanded);
}

fn settle(island: &mut Island) {
    for _ in 0..600 {
        if island.is_settled() {
            return;
        }
        island.advance(1.0 / 240.0);
    }
    panic!("Blob did not settle: {:?}", island.blob());
}

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.001, "{actual} vs {expected}");
}

#[test]
fn named_presets_match_the_specified_period_and_damping_ratio() {
    for (preset, response, damping) in [
        (SpringPreset::MORPH_ELASTIC, 0.46, 0.74),
        (SpringPreset::MORPH_EXPAND, 0.42, 0.78),
        (SpringPreset::MORPH_RETARGET, 0.38, 0.82),
        (SpringPreset::MORPH_MERGE, 0.36, 0.86),
        (SpringPreset::MORPH_COLLAPSE, 0.34, 0.88),
        (SpringPreset::DIGIT, 0.30, 0.90),
        (SpringPreset::CONTENT, 0.28, 1.0),
        (SpringPreset::MICRO, 0.22, 0.85),
        (SpringPreset::PRESS, 0.16, 0.90),
        (SpringPreset::REDUCED_MORPH, 0.12, 1.0),
        (SpringPreset::REDUCED_MICRO, 0.08, 1.0),
    ] {
        assert_eq!(
            (preset.response, preset.damping_fraction),
            (response, damping)
        );
    }
}

#[test]
fn geometry_and_sdf_share_the_compact_and_expanded_contours() {
    let mut island = Island::new(1920.0, false);
    assert!(island.is_settled());
    assert_eq!(island.next_deadline(), None);
    for (width, height, radius, exponent, morph) in [
        (216.0, 34.0, 17.0, 2.0, 0.0),
        (380.0, 144.0, 38.0, 3.6, 1.0),
    ] {
        if morph == 1.0 {
            open(&mut island);
            settle(&mut island);
        }
        let blob = island.blob();
        assert_eq!(
            blob,
            Blob {
                width,
                height,
                radius,
                exponent,
                hover: 0.0,
                morph
            }
        );
        assert_eq!(blob.sdf_distance(0.0, 0.0), -height / 2.0);
        assert_eq!(blob.sdf_distance(0.0, -height / 2.0), 0.0);
        assert_eq!(blob.sdf_distance(width / 2.0 + 3.0, 0.0), 3.0);
        assert!(blob.sdf_distance(width / 2.0, height / 2.0) > 0.0);
        let diagonal = radius / 2.0_f32.powf(1.0 / exponent);
        let x = width / 2.0 - radius + diagonal;
        let y = height / 2.0 - radius + diagonal;
        for (x_sign, y_sign) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
            close(blob.sdf_distance(x * x_sign, y * y_sign), 0.0);
            assert!(blob.sdf_distance((x - 0.1) * x_sign, y * y_sign) < 0.0);
            assert!(blob.sdf_distance((x + 0.1) * x_sign, y * y_sign) > 0.0);
        }
    }
}

#[test]
fn quick_tap_opens_before_hover_and_expanded_background_click_stays_open() {
    let mut island = Island::new(1920.0, false);
    island.pointer_move(0.0, TOP_MARGIN, ms(0));
    island.pointer_down(0.0, TOP_MARGIN);
    assert!(!island.is_settled());
    island.advance(0.016);
    let pressed = island.blob();
    assert!(pressed.width < 216.0);
    island.pointer_up(0.0, TOP_MARGIN, ms(16));
    assert_eq!(island.presentation(), Presentation::Expanded);
    assert_eq!(island.blob(), pressed);
    assert_eq!(island.next_deadline(), None);
    island.pointer_down(0.0, Y);
    island.pointer_up(0.0, Y, ms(17));
    assert_eq!(island.presentation(), Presentation::Expanded);
    settle(&mut island);
    assert_eq!(island.blob().hover, 0.0);
    island.outside_down();
    assert_eq!(island.presentation(), Presentation::Compact);
    settle(&mut island);
    assert_eq!(island.blob(), Island::new(1920.0, false).blob());
}

#[test]
fn drag_out_capture_loss_and_unmatched_release_cancel_the_click() {
    let mut island = Island::new(1920.0, false);
    island.pointer_up(0.0, Y, ms(0));
    assert_eq!(island.presentation(), Presentation::Compact);
    island.pointer_down(108.0, TOP_MARGIN); // Outside the round cap but inside its bounding box.
    island.pointer_up(0.0, Y, ms(1));
    assert_eq!(island.presentation(), Presentation::Compact);
    island.pointer_down(0.0, Y);
    island.pointer_move(100.0, TOP_MARGIN, ms(2));
    assert_eq!(island.next_deadline(), None);
    island.pointer_move(0.0, Y, ms(3));
    island.pointer_up(0.0, Y, ms(4));
    assert_eq!(island.presentation(), Presentation::Compact);
    island.pointer_down(0.0, Y);
    island.cancel_press();
    island.pointer_up(0.0, Y, ms(5));
    assert_eq!(island.presentation(), Presentation::Compact);

    island.pointer_down(107.0, Y);
    settle(&mut island);
    close(island.blob().width, 216.0 * 0.96);
    island.pointer_up(107.0, Y, ms(6));
    assert_eq!(island.presentation(), Presentation::Compact);
}

#[test]
fn hover_uses_one_deadline_and_never_opens_the_island() {
    let mut island = Island::new(1920.0, false);
    island.pointer_move(0.0, Y, ms(10));
    island.pointer_move(5.0, Y, ms(70));
    assert_eq!(island.next_deadline(), Some(ms(90)));
    island.pointer_move(0.0, TOP_MARGIN - 0.1, ms(89));
    assert_eq!(island.next_deadline(), None);
    island.expire(ms(90));
    assert!(island.is_settled());
    island.pointer_move(0.0, Y, ms(100));
    island.expire(ms(179));
    assert!(island.is_settled());
    island.expire(ms(180));
    assert!(!island.is_settled());
    assert_eq!(island.next_deadline(), None);
    settle(&mut island);
    let blob = island.blob();
    close(blob.width, 216.0 * 1.025);
    close(blob.height, 34.0 * 1.025);
    close(blob.radius, 17.0 * 1.025);
    assert_eq!(blob.hover, 1.0);
    island.expire(ms(600_000));
    assert_eq!(island.presentation(), Presentation::Compact);
    assert_eq!(island.blob(), blob);
    assert!(island.is_settled());
}

#[test]
fn opening_release_counts_as_entry_even_if_the_next_move_is_far_outside() {
    let mut island = Island::new(1920.0, false);
    open(&mut island);
    island.pointer_move(500.0, Y, ms(1));
    assert_eq!(island.next_deadline(), Some(ms(451)));
    island.expire(ms(450));
    assert_eq!(island.presentation(), Presentation::Expanded);
    island.expire(ms(451));
    assert_eq!(island.presentation(), Presentation::Compact);
    assert_eq!(island.next_deadline(), None);
}

#[test]
fn expanded_leave_uses_the_inclusive_padded_rectangle_and_reentry_cancels() {
    let mut island = Island::new(1920.0, false);
    open(&mut island);
    settle(&mut island);
    let left = -(380.0 / 2.0 + 12.0);
    let top = TOP_MARGIN - 12.0;
    let bottom = TOP_MARGIN + 144.0 + 12.0;
    island.pointer_move(0.0, Y, ms(500));
    for (x, y) in [(left, top), (-left, top), (left, bottom), (-left, bottom)] {
        island.pointer_move(x, y, ms(500));
        assert_eq!(island.next_deadline(), None);
    }
    island.pointer_move(left - 0.1, top, ms(510));
    island.pointer_move(left - 1.0, top, ms(600));
    assert_eq!(island.next_deadline(), Some(ms(960)));
    assert!(island.is_settled());
    island.pointer_move(left, bottom, ms(959));
    assert_eq!(island.next_deadline(), None);
    island.expire(ms(960));
    island.pointer_move(0.0, bottom + 0.1, ms(1000));
    island.expire(ms(1449));
    assert_eq!(island.presentation(), Presentation::Expanded);
    island.expire(ms(1450));
    assert_eq!(island.presentation(), Presentation::Compact);
    assert_eq!(island.next_deadline(), None);
}

#[test]
fn timely_outside_click_and_late_reentry_both_collapse() {
    let mut island = Island::new(1920.0, false);
    open(&mut island);
    island.pointer_move(0.0, Y, ms(1));
    island.pointer_move(500.0, Y, ms(2));
    island.outside_down();
    assert_eq!(island.presentation(), Presentation::Compact);
    assert_eq!(island.next_deadline(), None);

    island.pointer_down(0.0, Y);
    island.pointer_up(0.0, Y, ms(3));
    island.pointer_move(0.0, Y, ms(4));
    island.pointer_move(500.0, Y, ms(5));
    island.pointer_move(0.0, Y, ms(455));
    assert_eq!(island.presentation(), Presentation::Compact);
}

#[test]
fn pending_leave_rechecks_the_live_blob_if_it_grows_under_the_cursor() {
    let mut island = Island::new(1920.0, false);
    open(&mut island);
    island.pointer_move(0.0, Y, ms(1));
    island.pointer_move(135.0, Y, ms(2));
    assert_eq!(island.next_deadline(), Some(ms(452)));
    for _ in 0..64 {
        island.advance(1.0 / 144.0);
    }
    island.expire(ms(452));
    assert_eq!(island.next_deadline(), None);
    assert_eq!(island.presentation(), Presentation::Expanded);
}

#[test]
fn monitor_resize_and_rapid_reversal_retarget_the_visible_geometry() {
    let mut island = Island::new(260.0, false);
    assert_eq!(island.blob().width, 196.0);
    open(&mut island);
    settle(&mut island);
    assert_eq!(island.blob().width, 228.0);
    let narrow = island.blob();
    island.set_monitor_width(1920.0);
    assert_eq!(island.blob(), narrow);
    island.advance(0.03);
    let moving = island.blob();
    assert!(moving.width > narrow.width);
    island.outside_down();
    assert_eq!(island.blob(), moving);
    island.advance(0.001);
    assert!(island.blob().width > moving.width);
    let reversing = island.blob();
    open(&mut island);
    assert_eq!(island.blob(), reversing);
    settle(&mut island);
    assert_eq!(island.blob().width, 380.0);
}

#[test]
fn reduced_motion_retains_stroke_feedback_with_stationary_interaction_scale() {
    let mut island = Island::new(1920.0, false);
    island.pointer_move(0.0, Y, ms(0));
    island.expire(ms(80));
    settle(&mut island);
    island.set_reduced_motion(true);
    assert_eq!(island.blob().width, 216.0);
    island.pointer_move(500.0, Y, ms(81));
    settle(&mut island);
    island.pointer_down(0.0, Y);
    island.advance(0.016);
    let pressed = island.blob();
    assert_eq!(pressed.width, 216.0);
    assert!(pressed.hover > 0.0);
    island.pointer_up(0.0, Y, ms(100));
    let mut height = island.blob().height;
    for _ in 0..120 {
        island.advance(1.0 / 120.0);
        assert!((height..=144.0).contains(&island.blob().height));
        height = island.blob().height;
    }
    assert!(island.is_settled());
    assert_eq!(height, 144.0);
}

#[test]
fn morph_tracks_wall_time_at_60_120_144_and_240_hz() {
    for reduced in [false, true] {
        let snapshot = |hz| {
            let mut island = Island::new(1920.0, reduced);
            open(&mut island);
            for _ in 0..hz / 12 {
                island.advance(1.0 / hz as f32);
            }
            island.blob()
        };
        let expected = snapshot(60);
        for hz in [120, 144, 240] {
            let actual = snapshot(hz);
            close(actual.width, expected.width);
            close(actual.height, expected.height);
            close(actual.radius, expected.radius);
            close(actual.exponent, expected.exponent);
            close(actual.morph, expected.morph);
        }
    }
}

#[test]
fn morph_settles_within_one_frame_across_refresh_rates() {
    for reduced in [false, true] {
        let mut earliest = f32::INFINITY;
        let mut latest = 0.0_f32;
        for hz in [60, 120, 144, 240] {
            let mut island = Island::new(1920.0, reduced);
            open(&mut island);
            let dt = 1.0 / hz as f32;
            let ticks = (1..=2 * hz)
                .find(|_| {
                    island.advance(dt);
                    island.is_settled()
                })
                .expect("Expanded must settle");
            let time = ticks as f32 * dt;
            earliest = earliest.min(time);
            latest = latest.max(time);
        }
        assert!(
            latest - earliest <= 1.0 / 60.0,
            "settled between {earliest}s and {latest}s"
        );
    }
}
