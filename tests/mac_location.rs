//! Location reports, from vectors put together by hand from the tables of TS 100 392-18-1.

mod support;

use support::assert_close;
use support::tx::messages::pack;
use tetra::mac::location::{Age, Location, Report};

/// A number and its width.
type Bits = (u64, usize);

/// 52.5 degrees north and 13.5 degrees east, in units of 180/2^24 and 360/2^25 degrees.
const NORTH: u64 = 4_893_355;
const EAST: u64 = 1_258_291;

fn report(fields: &[Bits]) -> Report {
    match Location::parse(&pack(fields)) {
        Ok(Location::Report(report)) => report,
        other => panic!("{other:?}"),
    }
}

/// Table 6.1.
#[test]
fn table_6_1_short_location_report() {
    let found = report(&[
        (0, 2),
        (1, 2), // less than five minutes old
        (EAST, 25),
        (NORTH, 24),
        (2, 3),  // within 200 m
        (50, 7), // 16 * 1.038^37 km/h
        (6, 4),  // south-east
        (0, 1),
        (3, 8),
    ]);
    assert_close(found.latitude, 52.5, 1e-5);
    assert_close(found.longitude, 13.5, 1e-5);
    assert_eq!(found.accuracy_m, Some(200.0));
    assert_eq!(found.age, Age::Below(300));
    assert_close(found.speed_kmh.expect("told"), 63.6, 0.1);
    assert_eq!(found.heading_deg, Some(135.0));
}

#[test]
fn what_is_not_known_is_not_told() {
    let found = report(&[(0, 2), (3, 2), (0, 25), (0, 24), (7, 3), (127, 7), (15, 4)]);
    assert_eq!(
        (
            found.accuracy_m,
            found.speed_kmh,
            found.heading_deg,
            found.age
        ),
        (None, None, None, Age::Unknown)
    );
}

#[test]
fn south_and_west_are_negative() {
    let south = (1 << 24) - NORTH;
    let west = (1 << 25) - EAST;
    let found = report(&[
        (0, 2),
        (0, 2),
        (west, 25),
        (south, 24),
        (0, 3),
        (28, 7),
        (0, 4),
    ]);
    assert_close(found.latitude, -52.5, 1e-5);
    assert_close(found.longitude, -13.5, 1e-5);
    assert_eq!(found.speed_kmh, Some(28.0));
    // The ends of the range: tables for latitude and longitude, clauses 6.3.30 and 6.3.45.
    let found = report(&[(0, 4), (1 << 24, 25), (1 << 23, 24), (0, 3), (0, 7), (0, 4)]);
    assert_eq!((found.longitude, found.latitude), (-180.0, -90.0));
}

/// Tables 6.2, 6.69 and 6.122, with every shape and every kind of velocity.
#[test]
fn table_6_2_long_location_report() {
    // Shape, what follows the place, and the accuracy and height in it.
    type Shape = (u64, &'static [Bits], Option<f64>, Option<i32>);
    let shapes: [Shape; 10] = [
        (1, &[], None, None),
        (2, &[(0, 6)], Some(0.97664), None),
        (3, &[(0, 6), (10, 6), (5, 8), (1, 3)], Some(26.814), None),
        (4, &[(0, 1), (201, 11)], None, Some(0)),
        (5, &[(63, 6), (0, 1), (1202, 11)], None, Some(1002)),
        (
            6,
            &[(0, 6), (0, 6), (5, 8), (0, 1), (1927, 11), (1, 3)],
            Some(0.97664),
            Some(2525),
        ),
        (
            7,
            &[(0, 6), (0, 1), (1, 11), (2, 3)],
            Some(0.97664),
            Some(-200),
        ),
        (
            8,
            &[(0, 6), (0, 6), (5, 8), (0, 1), (0, 11), (1, 3), (1, 3)],
            Some(0.97664),
            None,
        ),
        (
            9,
            &[(5, 16), (100, 16), (0, 8), (9, 8), (1, 3)],
            Some(200.0),
            None,
        ),
        (10, &[(1, 3)], Some(20.0), None),
    ];
    let velocities: [(u64, &[Bits], bool); 8] = [
        (0, &[], false),
        (1, &[(20, 7)], false),
        (2, &[(20, 7), (1, 3)], false),
        (3, &[(20, 7), (1, 8)], false),
        (4, &[(20, 7), (1, 3), (1, 8), (1, 3)], false),
        (5, &[(20, 7), (64, 8)], true),
        (6, &[(20, 7), (1, 3), (64, 8), (1, 3)], true),
        (7, &[(20, 7), (1, 3), (1, 8), (1, 3), (64, 8), (1, 3)], true),
    ];
    for (shape, after, accuracy, altitude) in shapes {
        for (kind, velocity, heading) in velocities {
            let mut fields = vec![(1, 2), (3, 4), (1, 2), (0, 2), (shape, 4)];
            fields.extend([(EAST, 25), (NORTH, 24)]);
            fields.extend(after);
            fields.push((kind, 3));
            fields.extend(velocity);
            // No acknowledgement wanted, reason for sending.
            fields.extend([(0, 1), (0, 1), (1, 8)]);
            let found = report(&fields);
            assert_close(found.latitude, 52.5, 1e-5);
            assert_eq!(found.accuracy_m.is_some(), accuracy.is_some(), "{shape}");
            if let (Some(is), Some(should)) = (found.accuracy_m, accuracy) {
                assert_close(is, should, 0.001);
            }
            assert_eq!(found.altitude_m, altitude, "shape {shape}");
            assert_eq!(found.speed_kmh, (kind > 0).then_some(20.0));
            assert_eq!(found.heading_deg, heading.then_some(90.0), "kind {kind}");
            assert_eq!(found.age, Age::Below(5));
        }
    }
}

/// Tables 6.112 and 6.113.
#[test]
fn a_long_report_can_tell_the_time() {
    let with = |day: u64, hour: u64| {
        let head = [
            (1, 2),
            (3, 4),
            (2, 2),
            (day, 5),
            (hour, 5),
            (59, 6),
            (58, 6),
        ];
        let rest = [(1, 4), (EAST, 25), (NORTH, 24), (0, 3)];
        report(&[&head[..], &rest].concat()).age
    };
    assert_eq!(
        with(31, 23),
        Age::At {
            day: 31,
            hour: 23,
            minute: 59,
            second: 58
        }
    );
    assert_eq!(with(0, 23), Age::Unknown);
    assert_eq!(with(1, 24), Age::Unknown);
}

#[test]
fn a_report_without_a_position_says_so() {
    let bits = pack(&[
        (1, 2),
        (3, 4),
        (0, 2),
        (0, 4),
        (0, 3),
        (0, 1),
        (0, 1),
        (0, 8),
    ]);
    assert_eq!(Location::parse(&bits), Ok(Location::NoPosition));
}

#[test]
fn other_messages_are_recognised_only() {
    for (kind, extension) in [(1, 0), (1, 4), (1, 15), (2, 0), (3, 0)] {
        let bits = pack(&[(kind, 2), (extension, 4), (0, 60)]);
        assert_eq!(Location::parse(&bits), Ok(Location::Other));
    }
    // A shape whose length is not known.
    let bits = pack(&[(1, 2), (3, 4), (0, 2), (15, 4), (0, 60)]);
    assert_eq!(Location::parse(&bits), Ok(Location::Other));
    assert!(Location::parse(&pack(&[(0, 2), (0, 2), (0, 40)])).is_err());
}
