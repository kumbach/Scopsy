//! One night's darkness, altitudes and plan. No drawing here; see `tonight`.
//!
//! Times are Unix seconds. Hours shown and sent are this computer's local time.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use seestar::plan::{schedule, Plan, Slot};

use crate::sky::{self, Site};

/// Spacing of the points on an altitude curve.
pub const STEP: i64 = 600;
/// Planned times are rounded to this, the steps of the Seestar app.
const SNAP: i64 = 600;
/// Between the altitudes that are compared for the highest and the lowest.
const FINE: i64 = 300;
/// The shortest block, so that one can always be grabbed.
pub const MIN_BLOCK: i64 = 600;
const HOUR: i64 = 3600;

pub fn local(t: i64) -> DateTime<Local> {
    DateTime::from_timestamp(t, 0).unwrap_or_default().with_timezone(&Local)
}

pub fn clock(t: i64) -> String {
    local(t).format("%H:%M").to_string()
}

pub fn duration(seconds: i64) -> String {
    match (seconds / HOUR, seconds % HOUR / 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The local noon that begins the night `now` belongs to.
pub fn noon_before(now: i64) -> i64 {
    let now = local(now);
    let date = if now.hour() < 12 { now.date_naive().pred_opt() } else { Some(now.date_naive()) };
    date.and_then(noon_of).unwrap_or(now.timestamp())
}

/// The local noon of a day, which its night belongs to.
pub fn noon_of(date: NaiveDate) -> Option<i64> {
    let noon = date.and_hms_opt(12, 0, 0)?;
    Local.from_local_datetime(&noon).earliest().map(|t| t.timestamp())
}

/// The start of the local hour that contains `t`.
fn hour_floor(t: i64) -> i64 {
    let offset = local(t).offset().local_minus_utc() as i64;
    (t + offset).div_euclid(HOUR) * HOUR - offset
}

#[derive(Clone)]
pub struct Night {
    pub noon: i64,
    pub site: Site,
    /// What the chart covers: sunset to sunrise, in whole hours.
    pub start: i64,
    pub end: i64,
    /// Sun more than 12 and 18 degrees down. `None` in a bright summer night.
    pub dusk: Option<(i64, i64)>,
    pub dark: Option<(i64, i64)>,
    pub moon: Vec<f64>,
    /// Lit fraction, and whether it is growing.
    pub phase: (f64, bool),
}

impl Night {
    pub fn new(noon: i64, site: Site) -> Self {
        let sun: Vec<f64> =
            (0..1440).map(|m| sky::sun_altitude(site, (noon + m * 60) as f64)).collect();
        let below = |limit: f64| {
            let first = sun.iter().position(|&a| a < limit)? as i64;
            let last = sun.iter().rposition(|&a| a < limit)? as i64;
            Some((noon + first * 60, noon + (last + 1) * 60))
        };
        // Midnight sun: show the usual hours anyway.
        let (start, end) = match below(-0.83) {
            Some((set, rise)) => (hour_floor(set), hour_floor(rise + HOUR - 1)),
            None => (noon + 6 * HOUR, noon + 18 * HOUR),
        };
        Night {
            noon,
            site,
            start,
            end,
            dusk: below(-12.0),
            dark: below(-18.0),
            moon: times(start, end).map(|t| sky::moon_altitude(site, t as f64)).collect(),
            phase: sky::moon_phase((start + end) as f64 / 2.0),
        }
    }

    /// The hours worth using: full darkness, or the best the night offers.
    pub fn usable(&self) -> (i64, i64) {
        let (a, b) = self.dark.or(self.dusk).unwrap_or((self.start, self.end));
        // Whole steps inside the darkness.
        ((a + SNAP - 1).div_euclid(SNAP) * SNAP, b.div_euclid(SNAP) * SNAP)
    }

    pub fn title(&self) -> String {
        local(self.noon).format("%A night, %-d %B").to_string()
    }

    pub fn darkness(&self) -> String {
        match (self.dark, self.dusk) {
            (Some((a, b)), _) => format!("Dark {} to {}", clock(a), clock(b)),
            (None, Some((a, b))) => {
                format!("Never fully dark, darkest {} to {}", clock(a), clock(b))
            }
            (None, None) => "No darkness tonight".into(),
        }
    }

    pub fn moon_text(&self) -> String {
        let (lit, growing) = self.phase;
        let name = match (lit, growing) {
            (l, _) if l > 0.98 => "Full Moon".to_owned(),
            (l, _) if l < 0.02 => "New Moon".to_owned(),
            (l, true) => format!("Moon {:.0}%, growing", l * 100.0),
            (l, false) => format!("Moon {:.0}%, shrinking", l * 100.0),
        };
        let (from, to) = self.usable();
        let up: Vec<(i64, bool)> = times(self.start, self.end)
            .zip(&self.moon)
            .filter(|(t, _)| (from..=to).contains(t))
            .map(|(t, &alt)| (t, alt > 0.0))
            .collect();
        let change = |rising: bool| {
            up.windows(2).find(|w| w[0].1 != rising && w[1].1 == rising).map(|w| clock(w[1].0))
        };
        let when = match (up.iter().all(|u| u.1), change(true), change(false)) {
            (true, ..) => "up all night".into(),
            (_, Some(rise), Some(set)) => format!("rises about {rise}, sets about {set}"),
            (_, Some(rise), None) => format!("rises about {rise}"),
            (_, None, Some(set)) => format!("sets about {set}"),
            _ => "down all night".into(),
        };
        format!("{name}, {when}")
    }
}

fn times(start: i64, end: i64) -> impl Iterator<Item = i64> {
    (start..=end).step_by(STEP as usize)
}

/// A target's path across one night.
pub struct Track {
    /// Position for the equinox of the night.
    at: (f64, f64),
    site: Site,
    pub altitudes: Vec<f64>,
    /// Highest altitude while it is dark, and when.
    pub best: (f64, i64),
}

impl Track {
    pub fn new(night: &Night, ra: f64, dec: f64) -> Self {
        let at = sky::precess((ra, dec), night.start as f64);
        let alt = |t: i64| sky::altaz(at, night.site, t as f64).0;
        let (from, to) = night.usable();
        let best = (from..=to)
            .step_by(FINE as usize)
            .map(|t| (alt(t), t))
            .fold((f64::MIN, from), |a, b| if b.0 > a.0 { b } else { a });
        let altitudes = times(night.start, night.end).map(alt).collect();
        Track { at, site: night.site, altitudes, best }
    }

    /// Lowest and highest altitude during a block.
    pub fn range(&self, b: &Block) -> (f64, f64) {
        let (lowest, highest) = self.extremes(b);
        (lowest.0, highest.0)
    }

    /// Altitude and azimuth where it is lowest and highest during a block.
    pub fn extremes(&self, b: &Block) -> ((f64, f64), (f64, f64)) {
        let lower = |a: (f64, f64), b: (f64, f64)| if b.0 < a.0 { b } else { a };
        let higher = |a: (f64, f64), b: (f64, f64)| if b.0 > a.0 { b } else { a };
        (b.start..b.end)
            .step_by(FINE as usize)
            .chain([b.end])
            .map(|t| sky::altaz(self.at, self.site, t as f64))
            .fold(((f64::MAX, 0.0), (f64::MIN, 0.0)), |(lo, hi), a| (lower(lo, a), higher(hi, a)))
    }

    /// Distance from the Moon in the middle of a block.
    pub fn moon_distance(&self, b: &Block) -> f64 {
        sky::separation(self.at, sky::moon_position((b.start + b.end) as f64 / 2.0))
    }

    pub fn sun_distance(&self, t: i64) -> f64 {
        sky::separation(self.at, sky::sun_position(t as f64))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub name: String,
    pub notes: String,
    pub ra: f64,
    pub dec: f64,
    pub lp_filter: bool,
    /// Seconds, or `None` for whatever the telescope is set to.
    pub exposure_s: Option<u32>,
    /// Index into the palette, fixed so that colours survive a removal.
    pub color: usize,
    /// Properties in the file that this version does not know.
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// Time given to one target. `target` is an index into the target list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub target: usize,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grip {
    Start,
    End,
    Whole,
}

fn snap(t: i64) -> i64 {
    (t + SNAP / 2).div_euclid(SNAP) * SNAP
}

/// Schedule a target from `t` until the next block, or until darkness ends.
/// Inside another block, it takes over the rest of that block. Blocks stay
/// sorted and never overlap. Returns false if there is no room.
pub fn place(blocks: &mut Vec<Block>, target: usize, t: i64, night: &Night) -> bool {
    let t = snap(t).clamp(night.start, night.end - MIN_BLOCK);
    if let Some(i) = blocks.iter().position(|b| (b.start..b.end).contains(&t)) {
        let b = &mut blocks[i];
        if b.target == target || b.end - b.start < 2 * MIN_BLOCK {
            return false;
        }
        let t = t.clamp(b.start + MIN_BLOCK, b.end - MIN_BLOCK);
        let new = Block { target, start: t, end: b.end };
        b.end = t;
        blocks.insert(i + 1, new);
        return true;
    }
    let i = blocks.partition_point(|b| b.end <= t);
    let dark_end = night.usable().1;
    let limit = if t < dark_end { dark_end } else { night.end };
    let end = blocks.get(i).map_or(limit, |b| b.start.min(limit));
    let free_from = i.checked_sub(1).map_or(night.start, |p| blocks[p].end);
    let start = t.min(end - MIN_BLOCK).max(free_from);
    if end - start < MIN_BLOCK {
        return false;
    }
    blocks.insert(i, Block { target, start, end });
    true
}

/// Schedule a target in the next free time from `from` on, while it is dark and the target
/// is at least `min_altitude` high: for an hour, or less if there is no room for that.
pub fn fit(
    blocks: &mut Vec<Block>,
    target: usize,
    track: &Track,
    min_altitude: f64,
    from: i64,
    night: &Night,
) -> Option<Block> {
    let (dark, end) = night.usable();
    let from = (from.max(dark) + SNAP - 1).div_euclid(SNAP) * SNAP;
    for length in [HOUR, HOUR / 2, MIN_BLOCK] {
        let next = (from..=end - length)
            .step_by(SNAP as usize)
            .map(|start| Block { target, start, end: start + length })
            .filter(|new| blocks.iter().all(|b| b.end <= new.start || new.end <= b.start))
            .find(|new| track.range(new).0 >= min_altitude);
        if let Some(new) = next {
            blocks.insert(blocks.partition_point(|b| b.end <= new.start), new);
            return Some(new);
        }
    }
    None
}

/// Schedule a target at `t`, or when the block that is there ends. For an hour, or less if
/// the next one is sooner. It is up to the user whether it is dark and high enough.
pub fn fit_at(blocks: &mut Vec<Block>, target: usize, t: i64, night: &Night) -> Option<Block> {
    let (_, dark_end) = night.usable();
    let mut start = snap(t).clamp(night.start, night.end);
    let mut i = blocks.partition_point(|b| b.end <= start);
    loop {
        if let Some(b) = blocks.get(i).filter(|b| b.start < start + MIN_BLOCK) {
            start = start.max(b.end);
            i += 1;
            continue;
        }
        let limit = if start + MIN_BLOCK <= dark_end { dark_end } else { night.end };
        let end = blocks.get(i).map_or(limit, |b| b.start.min(limit)).min(start + HOUR);
        if end - start < MIN_BLOCK {
            return None;
        }
        let new = Block { target, start, end };
        blocks.insert(i, new);
        return Some(new);
    }
}

/// Is this edge shared with the neighbouring block?
pub fn touches(blocks: &[Block], i: usize, grip: Grip) -> bool {
    match grip {
        Grip::Start => i > 0 && blocks[i - 1].end == blocks[i].start,
        Grip::End => blocks.get(i + 1).is_some_and(|n| n.start == blocks[i].end),
        Grip::Whole => false,
    }
}

/// Drag a block or one of its edges to `t`. With `shared`, the neighbour's
/// edge moves along.
pub fn drag(blocks: &mut [Block], i: usize, grip: Grip, shared: bool, t: i64, night: &Night) {
    // An edge belongs to the block on its left: moving a start is the same as
    // moving the end of the one before, when they are joined.
    if grip == Grip::Start && shared {
        return drag(blocks, i - 1, Grip::End, true, t, night);
    }
    let before = if i > 0 { blocks[i - 1].end } else { night.start };
    let after = blocks.get(i + 1).map_or(night.end, |n| n.start);
    let (t, b) = (snap(t), blocks[i]);
    match grip {
        Grip::Start => blocks[i].start = t.min(b.end - MIN_BLOCK).max(before),
        Grip::End if shared => {
            let t = t.max(b.start + MIN_BLOCK).min(blocks[i + 1].end - MIN_BLOCK);
            blocks[i].end = t;
            blocks[i + 1].start = t;
        }
        Grip::End => blocks[i].end = t.max(b.start + MIN_BLOCK).min(after),
        Grip::Whole => {
            let start = t.min(after - (b.end - b.start)).max(before);
            blocks[i] = Block { start, end: start + b.end - b.start, ..b };
        }
    }
}

/// The part of the plan that is still ahead. A block that has begun starts
/// now and keeps its end.
pub fn remaining(blocks: &[Block], now: i64) -> Vec<Block> {
    let minute = now.div_euclid(60) * 60;
    blocks
        .iter()
        .filter(|b| b.end >= minute + 60)
        .map(|b| Block { start: b.start.max(minute), ..*b })
        .collect()
}

/// The name, start and end of each target of a plan that is sent at `now`.
pub fn planned_times(plan: &Plan, now: i64) -> Vec<(String, i64, i64)> {
    let midnight: NaiveDateTime = local(now).date_naive().into();
    let time = |t: &seestar::plan::Target| {
        let start = midnight + chrono::Duration::minutes(t.start_min.into());
        let start = Local.from_local_datetime(&start).earliest()?.timestamp();
        Some((t.target_name.clone(), start, start + i64::from(t.duration_min) * 60))
    };
    plan.targets.iter().filter_map(time).collect()
}

/// The plan as the telescope wants it, counting from the midnight before `now`.
pub fn to_plan(targets: &[Target], blocks: &[Block], now: i64) -> Result<Plan, String> {
    let blocks = remaining(blocks, now);
    let Some(last) = blocks.last() else {
        return Err("Every planned time has already passed".into());
    };
    let starts: Vec<String> = blocks.iter().map(|b| clock(b.start)).collect();
    let slots: Vec<Slot> = blocks
        .iter()
        .zip(&starts)
        .map(|(b, start)| {
            let t = &targets[b.target];
            Slot { name: &t.name, ra: t.ra, dec: t.dec, start, lp_filter: t.lp_filter }
        })
        .collect();
    let name = local(now).format("Scopsy %Y-%m-%d").to_string();
    let mut plan = schedule(&name, &slots, &clock(last.end)).map_err(|e| e.to_string())?;
    // `schedule` cannot know the day of the first target, nor about gaps.
    let midnight: NaiveDateTime = local(now).date_naive().into();
    let minutes = |t: i64| (local(t).naive_local() - midnight).num_minutes().max(0) as u32;
    for (t, b) in plan.targets.iter_mut().zip(&blocks) {
        t.start_min = minutes(b.start);
        t.duration_min = ((b.end - b.start) / 60) as u32;
        if let Some(s) = targets[b.target].exposure_s {
            t.set_exposure(s);
        }
    }
    Ok(plan)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SITE: Site = Site { lat: 53.5, lon: -113.5 };

    #[test]
    fn fits_a_target_at_a_time() {
        let n = night();
        let (dark, end) = n.usable();
        let mut blocks = Vec::new();
        let mut at = |t| fit_at(&mut blocks, 1, t, &n).map(|b| (b.start, b.end - b.start));
        let t = dark + 2 * HOUR;
        assert_eq!(at(t), Some((t, HOUR)));
        assert_eq!(at(t + 600), Some((t + HOUR, HOUR)), "after the one that is there");
        assert_eq!(at(t - HOUR / 2), Some((t - HOUR / 2, HOUR / 2)), "until the next");
        assert_eq!(at(t - HOUR / 2 - 300), Some((t + 2 * HOUR, HOUR)), "too short before");
        assert_eq!(at(end - 1200), Some((end - 1200, 1200)), "until it is light");
        assert_eq!(at(n.end), None);
        assert!(blocks.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn fits_a_target_into_free_time() {
        let n = night();
        let track = Track::new(&n, 5.588, -5.39); // the Orion Nebula
        let free = |blocks: &mut Vec<Block>, from| fit(blocks, 7, &track, 20.0, from, &n);
        let mut blocks = Vec::new();
        let first = free(&mut blocks, n.start).unwrap();
        assert_eq!((first.target, first.end - first.start), (7, HOUR));
        assert!(track.range(&first).0 >= 20.0, "high enough");
        let earlier = Block { start: first.start - SNAP, end: first.end - SNAP, ..first };
        assert!(first.start == n.usable().0 || track.range(&earlier).0 < 20.0, "the next time");
        // Others go beside it, never over it, and stay high enough.
        while let Some(b) = free(&mut blocks, n.start) {
            assert!(track.range(&b).0 >= 20.0);
        }
        assert!(
            blocks[1].start == first.end
                && blocks.len() > 3
                && blocks.windows(2).all(|w| w[0].end <= w[1].start)
        );
        // Not in the past.
        let late = first.end + 600;
        assert!(free(&mut Vec::new(), late).unwrap().start >= late);
        assert!(free(&mut Vec::new(), n.end).is_none());
        let south = Track::new(&n, 13.4, -47.5);
        assert!(fit(&mut Vec::new(), 0, &south, 20.0, n.start, &n).is_none(), "never up");
    }

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp()
    }

    /// Fixed hours, whatever the time zone of the computer running this.
    fn night() -> Night {
        let noon = at(2026, 12, 23, 12, 0);
        let mut n = Night::new(noon, SITE);
        (n.start, n.end) = (noon + 5 * HOUR, noon + 21 * HOUR);
        n.dark = Some((noon + 7 * HOUR + 60, noon + 19 * HOUR + 60));
        n
    }

    fn target(name: &str) -> Target {
        Target { name: name.into(), ra: 0.712, dec: 41.27, ..Default::default() }
    }

    #[test]
    fn a_night_belongs_to_its_evening() {
        let noon = at(2026, 12, 23, 12, 0);
        for now in [noon, at(2026, 12, 23, 23, 59), at(2026, 12, 24, 0, 5), noon + 86_399] {
            assert_eq!(noon_before(now), noon);
        }
        assert_eq!(noon_before(noon + 86_400), noon + 86_400);
    }

    #[test]
    fn darkness_by_season() {
        // 23 December 2026, starting at solar noon there (19:34 UTC).
        let winter = Night::new(1_798_054_440, SITE);
        let (a, b) = winter.dark.unwrap();
        assert!((sky::sun_altitude(SITE, a as f64) + 18.0).abs() < 0.2);
        assert!((sky::sun_altitude(SITE, b as f64) + 18.0).abs() < 0.2);
        assert!((b - a - 12 * HOUR).abs() < 600, "{}", b - a);
        assert!(winter.moon_text().starts_with("Full Moon"), "{}", winter.moon_text());
        assert_eq!(winter.moon.len() as i64, (winter.end - winter.start) / STEP + 1);
        // At this latitude June has no full darkness.
        let summer = Night::new(1_798_054_440 - 185 * 86_400, SITE);
        assert!(summer.dark.is_none());
        assert!(summer.usable().0 < summer.usable().1);
        // Midnight sun.
        let arctic = Night::new(summer.noon, Site { lat: 78.0, lon: -113.5 });
        assert_eq!(arctic.darkness(), "No darkness tonight");
        assert_eq!(arctic.end - arctic.start, 12 * HOUR);
    }

    #[test]
    fn placing_blocks() {
        let n = night();
        let (h, dark_end) = (|h: i64| n.noon + h * HOUR, n.usable().1);
        let mut b = Vec::new();
        assert!(place(&mut b, 0, h(8), &n));
        assert_eq!(b, [Block { target: 0, start: h(8), end: dark_end }]);
        // Takes over the rest of the block it lands in.
        assert!(place(&mut b, 1, h(11) + 100, &n));
        assert_eq!((b[0].end, b[1].start, b[1].end), (h(11), h(11), dark_end));
        // Before the first one, up to it.
        assert!(place(&mut b, 2, h(7), &n));
        assert_eq!(b[0], Block { target: 2, start: h(7), end: h(8) });
        // Not onto itself, nor into a full slot.
        assert!(!place(&mut b, 1, h(12), &n));
        let mut small = vec![Block { target: 0, start: h(8), end: h(8) + MIN_BLOCK }];
        assert!(!place(&mut small, 1, h(8), &n));
        assert!(b.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn dragging_blocks() {
        let n = night();
        let h = |h: i64| n.noon + h * HOUR;
        let block = |target, a, b| Block { target, start: h(a), end: h(b) };
        let start = [block(0, 7, 10), block(1, 10, 13), block(2, 15, 18)];
        let mut b = start;
        assert!(touches(&b, 0, Grip::End) && touches(&b, 1, Grip::Start));
        assert!(!touches(&b, 1, Grip::End) && !touches(&b, 0, Grip::Start));
        drag(&mut b, 1, Grip::Start, true, h(9), &n); // a shared edge moves both
        assert_eq!((b[0].end, b[1].start), (h(9), h(9)));
        drag(&mut b, 0, Grip::End, true, h(20), &n);
        assert_eq!(b[1].end - b[1].start, MIN_BLOCK);
        let mut b = start;
        drag(&mut b, 1, Grip::End, false, h(20), &n); // stops at the neighbour
        assert_eq!(b[1].end, h(15));
        let mut b = start;
        drag(&mut b, 2, Grip::Whole, false, h(1), &n);
        assert_eq!(b[2], block(2, 13, 16));
        drag(&mut b, 2, Grip::Whole, false, h(40), &n);
        assert_eq!(b[2].end, n.end);
    }

    #[test]
    fn plans_count_from_the_midnight_before_sending() {
        let targets = [target("M 31"), target("M 81")];
        let day = |d, h, m| at(2026, 12, d, h, m);
        let blocks = [
            Block { target: 0, start: day(23, 22, 0), end: day(24, 1, 0) },
            Block { target: 1, start: day(24, 1, 30), end: day(24, 5, 0) },
        ];
        let times = |blocks: &[Block], now| {
            let plan = to_plan(&targets, blocks, now).unwrap();
            plan.targets.iter().map(|t| (t.start_min, t.duration_min)).collect::<Vec<_>>()
        };
        assert_eq!(times(&blocks, day(23, 20, 0)), [(1320, 180), (1530, 210)]);
        // A first target after midnight must not look like last night's.
        assert_eq!(times(&blocks[1..], day(23, 20, 0)), [(1530, 210)]);
        // Sent after midnight, during the first block: it starts now.
        assert_eq!(times(&blocks, day(24, 0, 20)), [(20, 40), (90, 210)]);
        for now in [day(23, 20, 0), day(24, 0, 20)] {
            let plan = to_plan(&targets, &blocks, now).unwrap();
            let sent = [
                ("M 31".to_owned(), blocks[0].start.max(now), blocks[0].end),
                ("M 81".to_owned(), blocks[1].start, blocks[1].end),
            ];
            assert_eq!(planned_times(&plan, now), sent);
        }
        assert!(to_plan(&targets, &blocks, day(24, 5, 0)).is_err());
    }
}
