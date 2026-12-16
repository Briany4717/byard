//! Sky, the night sky over the Atacama desert on 16 December, hour by hour.
//!
//! The screen is `byld` (`src/main.byd`): the chart, the figures drawn over
//! it, the panel and the clock. The astronomy is Rust: [`stars`] is the table
//! of stars and [`sky`] works out where each one stands. The view asks the
//! [`Chart`] controller for the sky at a minute of the night and draws what
//! comes back.

pub mod sky;
pub mod stars;

/// The app.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Sky")
        .size(1200, 760)
        .provide(Chart)
}

/// Where the sky is seen from: San Pedro de Atacama, Chile.
const LATITUDE: f64 = -22.91;
const LONGITUDE: f64 = -68.20;
/// The chart's radius in pixels, the horizon's distance from the zenith.
const RADIUS: f64 = 290.0;

/// One star as the chart draws it.
#[derive(Clone, Debug, PartialEq, byard::IntoHostValue)]
pub struct Placed {
    /// Its name.
    pub name: String,
    /// What kind of star it is.
    pub kind: String,
    /// Its constellation.
    pub con: String,
    /// Apparent magnitude.
    pub mag: f64,
    /// Distance in light years, as written.
    pub ly: String,
    /// Altitude above the horizon, in degrees.
    pub alt: f64,
    /// Where it falls, from the chart's middle, in pixels.
    pub x: f64,
    /// Where it falls, from the chart's middle, in pixels, down.
    pub y: f64,
}

/// The sky, as a view calls it: `inject Chart as chart`.
#[byard::byard_controller]
#[derive(Clone, Default)]
pub struct Chart;

#[byard::byard_controller]
impl Chart {
    /// Every star of the table, placed for `minutes` after 21:00 on
    /// 16 December, local time (UTC-3). Those below the horizon come back
    /// with a negative altitude, still placed, for the view to leave out.
    #[allow(clippy::unused_self, reason = "a view calls it on the controller")]
    fn at(&self, minutes: i64) -> Vec<Placed> {
        place(minutes)
    }
}

/// The work behind `Chart::at`, which a view calls as `chart.at`.
#[must_use]
pub fn place(minutes: i64) -> Vec<Placed> {
    // 21:00 at UTC-3 is midnight UT on the 17th.
    let days = sky::since_j2000(2026, 12, 17, minutes);
    let lst = (sky::gmst(days) + LONGITUDE / 15.0).rem_euclid(24.0);
    stars::STARS
        .iter()
        .map(|s| {
            let (alt, az) = sky::alt_az(s.ra, s.dec, LATITUDE, lst);
            let (x, y) = sky::project(alt.max(0.0), az, RADIUS);
            Placed {
                name: s.name.into(),
                kind: s.kind.into(),
                con: s.con.into(),
                mag: s.mag,
                ly: s.ly.into(),
                alt,
                x,
                y,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(sky: &'a [Placed], name: &str) -> &'a Placed {
        sky.iter().find(|p| p.name == name).expect("in the table")
    }

    #[test]
    fn orion_rises_in_the_evening_and_sets_before_dawn() {
        let evening = place(0);
        let midnight = place(180);
        let dawn = place(480);
        let rigel = |sky: &[Placed]| find(sky, "Rigel").alt;
        assert!(rigel(&evening) > 0.0, "Rigel is up at 21:00");
        assert!(
            rigel(&midnight) > rigel(&evening),
            "and climbs till midnight"
        );
        assert!(rigel(&dawn) < rigel(&midnight), "and is low again by 05:00");
    }

    #[test]
    fn the_cross_is_low_until_late() {
        let evening = place(0);
        let late = place(480);
        assert!(find(&late, "Acrux").alt > find(&evening, "Acrux").alt);
    }

    #[test]
    fn nothing_falls_outside_the_rim() {
        for p in place(240) {
            assert!(
                p.x.hypot(p.y) <= RADIUS + 1e-9,
                "{} is off the chart",
                p.name
            );
        }
    }
}
