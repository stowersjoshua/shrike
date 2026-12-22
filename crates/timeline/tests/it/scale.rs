use jiff::civil::Weekday;
use proptest::prelude::*;
use timeline::{Metrics, Scale, Zoom, accepted_days, days_off, header, today_x};

use crate::fixture::{TODAY, catalog, day};

fn first(month: i8, on: i8) -> f64 {
    f64::from(timeline::day_number(day(month, on)))
}

fn any_scale() -> impl Strategy<Value = Scale> {
    (0.2..96.0, 0.0..47_000.0, -500.0..500.0).prop_map(|(ppd, day, x)| Scale::new(ppd, day, x))
}

proptest! {
    #[test]
    fn dates_and_pixels_convert_both_ways(scale in any_scale(), x in -5_000.0..5_000.0) {
        prop_assert!((scale.x_of(scale.day_at(x)) - x).abs() < 1e-5);
    }

    #[test]
    fn cap_gantt_view__zoom_keeps_the_date_under_the_pointer(
        scale in any_scale(),
        steps in prop::collection::vec(0.3..3.0, 1..30),
        x in 0.0..2_560.0,
    ) {
        let date = scale.day_at(x);
        let zoomed = steps.iter().fold(scale, |s, factor| s.zoom_by(*factor, x));
        prop_assert!((zoomed.x_of(date) - x).abs() < 1e-5);
    }

    #[test]
    fn a_resize_keeps_the_middle(scale in any_scale(), from in 1.0..2_000.0, to in 1.0..2_000.0) {
        let resized = scale.resize(from, to);
        prop_assert!((resized.day_at(to / 2.0) - scale.day_at(from / 2.0)).abs() < 1e-6);
    }

    #[test]
    fn fit_shows_everything(start in 0.0..40_000.0, length in 1.0..3_000.0, width in 800.0..2_560.0) {
        let visible = Scale::fit(start..start + length, width, 20.0).visible(width);
        prop_assert!(visible.start <= start && visible.end >= start + length);
    }

    #[test]
    fn header_cells_cover_the_view_and_hold_their_text(scale in any_scale(), width in 1.0..2_560.0) {
        let metrics = Metrics::COMPACT;
        let bands = header(scale, width, &metrics, Weekday::Monday);
        for band in [&bands.top, &bands.bottom] {
            prop_assert!(band[0].x <= 1e-6);
            prop_assert!(band.windows(2).all(|w| (w[0].x + w[0].width - w[1].x).abs() < 1e-6));
            let last = &band[band.len() - 1];
            prop_assert!(last.x + last.width >= width - 1e-6);
            prop_assert!(band.len() < 200);
            for cell in band {
                let text = cell.text.chars().count() as f64 * metrics.letter_width;
                prop_assert!(cell.text_x >= cell.x && cell.text_x + text <= cell.x + cell.width);
            }
        }
        prop_assert!(bands.bottom.iter().all(|cell| !cell.text.is_empty()));
    }
}

#[test]
fn fit_shows_the_start_of_a_plan_that_is_too_long() {
    // One task of 1971 and one of 2099, with nothing between them.
    let scale = Scale::fit(400.0..47_400.0, 1_000.0, 20.0);
    assert_eq!(scale.pixels_per_day(), Scale::MIN_PIXELS_PER_DAY);
    assert!((scale.x_of(400.0) - 20.0).abs() < 1e-9);
}

#[test]
fn zoom_stops_at_its_limits_and_ignores_nonsense() {
    let scale = Scale::new(16.0, 100.0, 0.0);
    assert_eq!(scale.zoom_by(1e9, 0.0).pixels_per_day(), Scale::MAX_PIXELS_PER_DAY);
    assert_eq!(scale.zoom_by(0.0, 0.0).pixels_per_day(), Scale::MIN_PIXELS_PER_DAY);
    assert_eq!(scale.zoom_by(f64::NAN, 0.0), scale);
    for zoom in Zoom::ALL {
        assert_eq!(scale.zoom_to(zoom.pixels_per_day(), 5.0).zoom(), zoom);
    }
}

#[test]
fn reveal_scrolls_only_when_needed() {
    let scale = Scale::new(10.0, 100.0, 0.0);
    assert_eq!(scale.reveal(110.0..120.0, 400.0, 10.0), scale);
    let later = scale.reveal(150.0..160.0, 400.0, 10.0);
    assert!((later.x_of(160.0) - 390.0).abs() < 1e-9);
    let earlier = scale.reveal(50.0..60.0, 400.0, 10.0);
    assert!((earlier.x_of(50.0) - 10.0).abs() < 1e-9);
    let long = scale.reveal(50.0..500.0, 400.0, 10.0);
    assert!((long.x_of(50.0) - 10.0).abs() < 1e-9);
}

#[test]
fn headers_change_their_units_with_the_zoom() {
    let text = |zoom: Zoom| {
        let bands = header(
            Scale::new(zoom.pixels_per_day(), first(1, 10), 0.0),
            400.0,
            &Metrics::COMPACT,
            Weekday::Monday,
        );
        let band = |cells: &[timeline::HeaderCell]| {
            cells.iter().map(|c| c.text.clone()).collect::<Vec<_>>().join(" | ")
        };
        format!("{zoom:?}\n  {}\n  {}\n", band(&bands.top), band(&bands.bottom))
    };
    insta::assert_snapshot!(Zoom::ALL.map(text).concat());
}

#[test]
fn a_month_keeps_its_name_in_view_while_it_scrolls_out() {
    let metrics = Metrics::COMPACT;
    let name = |day: f64| {
        header(Scale::new(16.0, day, 0.0), 400.0, &metrics, Weekday::Monday).top[0].clone()
    };
    assert_eq!(name(first(1, 10)).text_x, metrics.label_padding);
    let leaving = name(first(1, 31));
    assert_eq!(leaving.text, "January 2027");
    assert!(leaving.text_x < 0.0);
}

#[test]
fn cap_gantt_view__days_off_are_shaded_and_today_is_marked() {
    let mut calendar = catalog().calendar;
    calendar.holidays = vec![day(1, 8), day(1, 13)];
    let scale = Scale::new(10.0, first(1, 4), 0.0);
    // Friday joins its weekend; the 13th stands alone.
    let expected = [(40.0, 70.0), (90.0, 100.0), (120.0, 140.0)];
    assert_eq!(days_off(scale, 140.0, &calendar), expected);
    assert_eq!(days_off(Scale::new(1.0, first(1, 4), 0.0), 140.0, &calendar), []);
    assert_eq!(today_x(scale, TODAY), 145.0);
}

#[test]
fn the_band_of_weeks_begins_where_the_users_region_begins_them() {
    let scale = Scale::new(8.0, first(1, 1), 0.0);
    for (first, dates) in [(Weekday::Monday, ["4", "11"]), (Weekday::Sunday, ["3", "10"])] {
        let band = header(scale, 400.0, &Metrics::COMPACT, first).bottom;
        let found: Vec<_> = band.iter().map(|cell| cell.text.as_str()).skip(1).take(2).collect();
        assert_eq!(found, dates, "{first:?}");
    }
}

#[test]
fn scrolling_ends_soon_after_the_last_date_of_wrike_or_of_the_plan() {
    let accepted = accepted_days();
    let end = f64::from(accepted.end);
    let near = |left: f64, plan: std::ops::Range<f64>| {
        Scale::new(10.0, left, 0.0).kept_near(plan, 30.0, 400.0).visible(400.0)
    };
    let plan = first(1, 4)..first(2, 4);
    let view = Scale::new(10.0, first(1, 4), 0.0).visible(400.0);
    assert_eq!(near(first(1, 4), plan.clone()), view, "nothing changes inside");
    assert_eq!(near(end + 9_000.0, plan.clone()).end, end + 30.0);
    assert_eq!(near(-900_000.0, plan.clone()).start, f64::from(accepted.start) - 30.0);
    assert_eq!(near(end + 9_000.0, plan.start..end + 500.0).end, end + 530.0);
}
