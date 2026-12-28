//! Reports of where a radio is: the Location Information Protocol of TS 100 392-18-1 V1.7.2.
//!
//! Written from the standard. The existing decoder reads another layout, which is not the one of
//! this protocol. Requests, triggers and everything else but the reports themselves are recognised
//! and not read.

use super::bits::{BitReader, Short};

/// A message of the protocol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Location {
    /// Where the radio is.
    Report(Report),
    /// The radio could not tell where it is.
    NoPosition,
    /// Another message of the protocol.
    Other,
}

/// Where a radio is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    /// Degrees north.
    pub latitude: f64,
    /// Degrees east.
    pub longitude: f64,
    /// How far off it can be, in metres. `None` if that is not known.
    pub accuracy_m: Option<f64>,
    /// Height over the ellipsoid in metres.
    pub altitude_m: Option<i32>,
    /// Speed over ground in km/h.
    pub speed_kmh: Option<f64>,
    /// Direction of travel in degrees from north, clockwise.
    pub heading_deg: Option<f64>,
    /// How old it is.
    pub age: Age,
}

/// How old a position is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Age {
    /// Not told.
    Unknown,
    /// Less than so many seconds.
    Below(u16),
    /// Measured at a certain time in UTC.
    At {
        /// Of the month.
        day: u8,
        /// 0 to 23.
        hour: u8,
        /// 0 to 59.
        minute: u8,
        /// 0 to 59.
        second: u8,
    },
}

impl Location {
    /// Reads a message, after the protocol identifier.
    ///
    /// # Errors
    ///
    /// If a mandatory field is missing.
    pub fn parse(bits: &[u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        match r.take(2)? {
            0 => short(&mut r),
            1 if r.take(4)? == 3 => long(&mut r),
            _ => Ok(Self::Other),
        }
    }
}

/// Table 6.1.
fn short(r: &mut BitReader<'_>) -> Result<Location, Short> {
    let age = age(r)?;
    let (longitude, latitude) = place(r)?;
    // Table 6.93, the upper ends of the ranges.
    let accuracy_m = match r.take(3)? {
        0 => Some(2.0),
        1 => Some(20.0),
        2 => Some(200.0),
        3 => Some(2_000.0),
        4 => Some(20_000.0),
        5 => Some(200_000.0),
        _ => None,
    };
    let speed_kmh = speed(r)?;
    // Table 6.45: the last value also means that the direction is not known.
    let heading_deg = match r.take(4)? {
        15 => None,
        value => Some(f64::from(value) * 22.5),
    };
    Ok(Location::Report(Report {
        latitude,
        longitude,
        accuracy_m,
        altitude_m: None,
        speed_kmh,
        heading_deg,
        age,
    }))
}

/// Table 6.2.
fn long(r: &mut BitReader<'_>) -> Result<Location, Short> {
    let age = match r.take(2)? {
        1 => age(r)?,
        2 => {
            let (day, hour) = (r.small(5)?, r.small(5)?);
            let (minute, second) = (r.small(6)?, r.small(6)?);
            if (1..=31).contains(&day) && hour < 24 && minute < 60 && second < 60 {
                Age::At {
                    day,
                    hour,
                    minute,
                    second,
                }
            } else {
                Age::Unknown
            }
        }
        _ => Age::Unknown,
    };
    let shape = r.take(4)?;
    if shape == 0 {
        return Ok(Location::NoPosition);
    }
    if shape > 10 {
        // Reserved, or an extension whose length is not known.
        return Ok(Location::Other);
    }
    let (longitude, latitude) = place(r)?;
    let mut altitude_m = None;
    let accuracy_m = match shape {
        // A point.
        1 => None,
        // Circles and ellipses, with or without height.
        2 => accuracy(r)?,
        3 => ellipse(r)?,
        4 => {
            altitude_m = altitude(r)?;
            None
        }
        5 | 7 => {
            let across = accuracy(r)?;
            altitude_m = altitude(r)?;
            if shape == 7 {
                r.take(3)?;
            }
            across
        }
        6 | 8 => {
            // Unlike in the plain ellipse the height comes before the confidence.
            let across = ellipse_with_altitude(r, &mut altitude_m)?;
            if shape == 8 {
                r.take(3)?;
            }
            across
        }
        // An arc: inner and outer radius, two angles, confidence. The place is its centre, so it
        // can be off by the outer radius, which is in steps of 2 m: table 6.90.
        9 => {
            r.take(16)?;
            let outer = r.take(16)?;
            r.slice(8 + 8 + 3)?;
            Some(f64::from(outer) * 2.0)
        }
        // A point with the position error of the short report.
        _ => match r.take(3)? {
            error @ 0..=5 => Some(2.0 * 10_f64.powi(error as i32)),
            _ => None,
        },
    };
    let kind = r.take(3)?;
    let mut speed_kmh = None;
    let mut heading_deg = None;
    if kind != 0 {
        speed_kmh = speed(r)?;
        // What lies between speed and direction, by table 6.123.
        let between = match kind {
            5 => 0,
            6 => 3,
            7 => 3 + 8 + 3,
            _ => usize::MAX,
        };
        if between < usize::MAX {
            r.slice(between)?;
            heading_deg = Some(f64::from(r.take(8)?) * 360.0 / 256.0);
        }
    }
    Ok(Location::Report(Report {
        latitude,
        longitude,
        accuracy_m,
        altitude_m,
        speed_kmh,
        heading_deg,
        age,
    }))
}

fn age(r: &mut BitReader<'_>) -> Result<Age, Short> {
    Ok(match r.take(2)? {
        0 => Age::Below(5),
        1 => Age::Below(5 * 60),
        2 => Age::Below(30 * 60),
        _ => Age::Unknown,
    })
}

/// Longitude in 25 bits and latitude in 24, both in two's complement.
fn place(r: &mut BitReader<'_>) -> Result<(f64, f64), Short> {
    let signed = |value: u32, bits: u32| f64::from((value << (32 - bits)).cast_signed());
    // Shifted to the top of 32 bits, the full range is 2^32.
    let longitude = signed(r.take(25)?, 25) * 360.0 / 4_294_967_296.0;
    let latitude = signed(r.take(24)?, 24) * 180.0 / 4_294_967_296.0;
    Ok((longitude, latitude))
}

fn speed(r: &mut BitReader<'_>) -> Result<Option<f64>, Short> {
    Ok(match r.take(7)? {
        127 => None,
        slow @ 0..=28 => Some(f64::from(slow)),
        fast => Some(16.0 * 1.038_f64.powi(fast as i32 - 13)),
    })
}

fn accuracy(r: &mut BitReader<'_>) -> Result<Option<f64>, Short> {
    Ok(match r.take(6)? {
        63 => None,
        value => Some(2.0 * 1.2_f64.powi(value as i32 + 5) - 4.0),
    })
}

/// Half axes, angle and confidence. The larger half axis counts.
fn ellipse(r: &mut BitReader<'_>) -> Result<Option<f64>, Short> {
    let across = larger(accuracy(r)?, accuracy(r)?);
    r.slice(8 + 3)?;
    Ok(across)
}

fn ellipse_with_altitude(
    r: &mut BitReader<'_>,
    altitude_m: &mut Option<i32>,
) -> Result<Option<f64>, Short> {
    let across = larger(accuracy(r)?, accuracy(r)?);
    r.take(8)?;
    *altitude_m = altitude(r)?;
    r.take(3)?;
    Ok(across)
}

fn larger(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    Some(a?.max(b?))
}

fn altitude(r: &mut BitReader<'_>) -> Result<Option<i32>, Short> {
    // Whether it was measured or worked out.
    r.flag()?;
    Ok(match r.take(11)? as i32 {
        0 => None,
        low @ 1..=1201 => Some(low - 201),
        middle @ 1202..=1926 => Some(1_002 + 2 * (middle - 1_202)),
        high => Some(2_525 + 75 * (high - 1_927)),
    })
}
