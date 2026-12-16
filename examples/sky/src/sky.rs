//! Where a star stands in the sky for a place and a moment, and where that
//! falls on the chart.
//!
//! The chart is the whole sky seen from below: the zenith in the middle, the
//! horizon at the rim, north up and east to the left, as a sky looks when you
//! lie on your back with your head to the north. Distance from the middle is
//! proportional to the angle from the zenith.

use std::f64::consts::PI;

/// Days from 1970-01-01 to a date in the proleptic Gregorian calendar
/// (Howard Hinnant's `days_from_civil`).
#[must_use]
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Greenwich mean sidereal time, in hours, for a moment given as days since
/// J2000.0 (2000-01-01 12:00 UT).
#[must_use]
pub fn gmst(days: f64) -> f64 {
    (18.697_374_558 + 24.065_709_824_419_08 * days).rem_euclid(24.0)
}

/// Days since J2000.0 for a moment in UT.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn since_j2000(year: i64, month: i64, day: i64, minutes: i64) -> f64 {
    let whole = days_from_civil(year, month, day) - days_from_civil(2000, 1, 1);
    whole as f64 - 0.5 + minutes as f64 / 1440.0
}

/// Altitude and azimuth, in degrees, of a star at right ascension `ra`
/// (hours) and declination `dec` (degrees), seen from latitude `lat` when the
/// local sidereal time is `lst` (hours). Azimuth runs from north through east.
#[must_use]
pub fn alt_az(ra: f64, dec: f64, lat: f64, lst: f64) -> (f64, f64) {
    let ha = (lst - ra) * PI / 12.0;
    let (dec, lat) = (dec.to_radians(), lat.to_radians());
    let alt = (dec.sin() * lat.sin() + dec.cos() * lat.cos() * ha.cos()).asin();
    let az =
        (-dec.cos() * ha.sin()).atan2(dec.sin() * lat.cos() - dec.cos() * lat.sin() * ha.cos());
    (alt.to_degrees(), az.to_degrees().rem_euclid(360.0))
}

/// Where a point of the sky falls on a chart of radius `radius` centred on
/// the origin, y down.
#[must_use]
pub fn project(alt: f64, az: f64, radius: f64) -> (f64, f64) {
    let r = radius * (90.0 - alt) / 90.0;
    let az = az.to_radians();
    (-r * az.sin(), -r * az.cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, by: f64) -> bool {
        (a - b).abs() < by
    }

    #[test]
    fn the_epoch_is_ten_thousand_nine_hundred_fifty_seven_days_in() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 1, 1), 10_957);
        assert_eq!(
            days_from_civil(2000, 3, 1) - days_from_civil(2000, 2, 1),
            29
        );
    }

    #[test]
    fn sidereal_time_at_the_epoch() {
        assert!(near(gmst(0.0), 18.697, 0.001));
        // A sidereal day is about four minutes short of a solar one.
        assert!(near(gmst(1.0) - gmst(0.0), 0.0657, 0.001));
    }

    #[test]
    fn a_star_on_the_meridian_stands_at_ninety_less_the_gap() {
        let (alt, az) = alt_az(6.752, -16.716, -22.91, 6.752);
        assert!(near(alt, 90.0 - (-16.716_f64 + 22.91).abs(), 1e-6));
        // Its declination is north of the zenith's, so it crosses in the north.
        assert!(near(az, 0.0, 1e-6) || near(az, 360.0, 1e-6));
    }

    #[test]
    fn a_star_east_of_the_meridian_is_in_the_east() {
        let (_, az) = alt_az(8.0, 0.0, -22.91, 6.0);
        assert!(az > 0.0 && az < 180.0);
    }

    #[test]
    fn the_zenith_is_the_middle_and_north_is_up() {
        assert_eq!(project(90.0, 123.0, 290.0), (0.0, 0.0));
        let (x, y) = project(0.0, 0.0, 290.0);
        assert!(near(x, 0.0, 1e-9) && near(y, -290.0, 1e-9));
        let (x, _) = project(0.0, 90.0, 290.0);
        assert!(near(x, -290.0, 1e-9));
    }
}
