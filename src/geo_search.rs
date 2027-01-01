use std::io::Write;
use std::ops::{Range, RangeInclusive};

use crate::geo::{NOT_A_UNIT, show_distance, write_place};
use crate::places::{
    LATITUDE_LIMIT, LONGITUDE_LIMIT, beside, cell, center, distance, read_place, read_unit,
};
use crate::sorted_set::{self, SortedSet, read_score};
use crate::{
    Key, Locks, NOT_A_NUMBER, SYNTAX_ERROR, bulk, commands, keys, parse_number, shorten,
    wrong_number,
};

const HALF_TURN: f64 = 20_037_726.37;
const COLD_LATITUDES: [f64; 2] = [66.0, 80.0];
const MARGIN: f64 = 1e-6;
const MOST_HALVES: u32 = 26;
const OUTSIDE: f64 = (1u64 << (2 * MOST_HALVES)) as f64;
const STEPS: [(i64, i64); 9] = [
    (0, 0),
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (1, 1),
    (-1, 1),
    (1, -1),
    (-1, -1),
];

const NOT_A_RADIUS: &str = "-ERR need numeric radius\r\n";
const NOT_A_WIDTH: &str = "-ERR need numeric width\r\n";
const NOT_A_HEIGHT: &str = "-ERR need numeric height\r\n";
const NEGATIVE_RADIUS: &str = "-ERR radius cannot be negative\r\n";
const NEGATIVE_SIDE: &str = "-ERR height or width cannot be negative\r\n";
const NOT_CORNERS: &str = "-ERR invalid number of vertices\r\n";
const FEW_CORNERS: &str = "-ERR GEOSEARCH BYPOLYGON must have at least 3 vertices\r\n";
const LOW_COUNT: &str = "-ERR COUNT must be > 0\r\n";
const ANY_ALONE: &str = "-ERR the ANY argument requires COUNT argument\r\n";
const STORE_WITH: &str = " is not compatible with WITHDIST, WITHHASH and WITHCOORD options\r\n";

type Place = (f64, f64);
type Steps = RangeInclusive<i64>;
type Outcome<T> = Result<T, String>;

#[derive(Default)]
struct Search<'a> {
    from: &'static [u8],
    by: &'static [u8],
    center: Place,
    reach: (f64, f64),
    corners: Vec<Place>,
    unit: f64,
    reversed: Option<bool>,
    count: Option<usize>,
    any: bool,
    with_distance: bool,
    with_cell: bool,
    with_place: bool,
    target: Option<&'a Key>,
    stores_distance: bool,
}

struct Found<'a> {
    name: &'a [u8],
    score: f64,
    place: Place,
    distance: f64,
}

impl<'a> Search<'a> {
    fn read(name: &[u8], request: &'a [Key], set: &SortedSet) -> Outcome<Search<'a>> {
        let mut search = Search::default();
        let words = match name {
            b"GEOSEARCH" => &request[2..],
            b"GEOSEARCHSTORE" => {
                search.target = Some(&request[1]);
                &request[3..]
            }
            b"GEORADIUS" | b"GEORADIUS_RO" => {
                search.center = read_place(&request[2], &request[3])?;
                search.read_circle(&request[4], &request[5])?;
                &request[6..]
            }
            _ => {
                search.center = find_member(&request[2], set)?;
                if set.len() > 0 {
                    search.read_circle(&request[3], &request[4])?;
                }
                &request[5..]
            }
        };
        search.read_options(name, words, set)?;
        if search.target.is_some()
            && (search.with_distance || search.with_cell || search.with_place)
        {
            let start = if name == b"GEOSEARCHSTORE" {
                "GEOSEARCHSTORE"
            } else {
                "STORE option in GEORADIUS"
            };
            return Err(format!("-ERR {start}{STORE_WITH}"));
        }
        if name.starts_with(b"GEOSEARCH") {
            let missing = if search.from.is_empty() {
                "FROMMEMBER or FROMLONLAT"
            } else {
                "BYRADIUS, BYBOX and BYPOLYGON"
            };
            if search.from.is_empty() || search.by.is_empty() {
                let name = String::from_utf8_lossy(&request[0]);
                return Err(format!(
                    "-ERR exactly one of {missing} can be specified for {name}\r\n"
                ));
            }
        }
        if search.any && search.count.is_none() {
            return Err(ANY_ALONE.into());
        }
        Ok(search)
    }

    fn read_options(&mut self, name: &[u8], words: &'a [Key], set: &SortedSet) -> Outcome<()> {
        let is_search = name.starts_with(b"GEOSEARCH");
        let can_store = name == b"GEORADIUS" || name == b"GEORADIUSBYMEMBER";
        let mut rest = words;
        while let [word, after @ ..] = rest {
            rest = after;
            match (word.to_ascii_uppercase().as_slice(), after) {
                (b"ASC", _) => self.reversed = Some(false),
                (b"DESC", _) => self.reversed = Some(true),
                (b"ANY", _) => self.any = true,
                (b"WITHDIST", _) => self.with_distance = true,
                (b"WITHHASH", _) => self.with_cell = true,
                (b"WITHCOORD", _) => self.with_place = true,
                (b"COUNT", [count, after @ ..]) => {
                    let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                    let count = usize::try_from(count).ok().filter(|count| *count > 0);
                    self.count = Some(count.ok_or(LOW_COUNT)?);
                    rest = after;
                }
                (b"STOREDIST", _) if name == b"GEOSEARCHSTORE" => self.stores_distance = true,
                (option @ (b"STORE" | b"STOREDIST"), [target, after @ ..]) if can_store => {
                    self.target = Some(target);
                    self.stores_distance = option == b"STOREDIST";
                    rest = after;
                }
                (b"FROMMEMBER", [member, after @ ..])
                    if is_search && is_free(&mut self.from, b"FROMMEMBER") =>
                {
                    self.center = find_member(member, set)?;
                    rest = after;
                }
                (b"FROMLONLAT", [longitude, latitude, after @ ..])
                    if is_search && is_free(&mut self.from, b"FROMLONLAT") =>
                {
                    self.center = read_place(longitude, latitude)?;
                    rest = after;
                }
                (b"BYRADIUS", [radius, unit, after @ ..])
                    if is_search && is_free(&mut self.by, b"BYRADIUS") =>
                {
                    self.read_circle(radius, unit)?;
                    rest = after;
                }
                (b"BYBOX", [width, height, unit, after @ ..])
                    if is_search && is_free(&mut self.by, b"BYBOX") =>
                {
                    let width = read_score(width).ok_or(NOT_A_WIDTH)?;
                    let height = read_score(height).ok_or(NOT_A_HEIGHT)?;
                    self.read_reach((width / 2.0, height / 2.0), unit, NEGATIVE_SIDE)?;
                    rest = after;
                }
                (b"BYPOLYGON", [count, after @ ..])
                    if is_search
                        && !after.is_empty()
                        && is_free(&mut self.from, b"BYPOLYGON")
                        && is_free(&mut self.by, b"BYPOLYGON") =>
                {
                    rest = self.read_polygon(count, after)?;
                }
                _ => return Err(SYNTAX_ERROR.into()),
            }
        }
        Ok(())
    }

    fn read_circle(&mut self, radius: &[u8], unit: &[u8]) -> Outcome<()> {
        let radius = read_score(radius).ok_or(NOT_A_RADIUS)?;
        self.by = b"BYRADIUS";
        self.read_reach((radius, radius), unit, NEGATIVE_RADIUS)
    }

    fn read_reach(&mut self, reach: (f64, f64), unit: &[u8], negative: &str) -> Outcome<()> {
        if reach.0 < 0.0 || reach.1 < 0.0 {
            return Err(negative.into());
        }
        self.unit = read_unit(unit).ok_or(NOT_A_UNIT)?;
        self.reach = (reach.0 * self.unit, reach.1 * self.unit);
        Ok(())
    }

    fn read_polygon(&mut self, count: &[u8], words: &'a [Key]) -> Outcome<&'a [Key]> {
        let count = parse_number(count, i32::MIN.into()..=i32::MAX.into()).ok_or(NOT_CORNERS)?;
        let count = usize::try_from(count).ok().filter(|count| *count > 2);
        let split = count.and_then(|count| words.split_at_checked(count.saturating_mul(2)));
        let (corners, rest) = split.ok_or(FEW_CORNERS)?;
        let corners = corners.as_chunks().0.iter();
        let corners = corners.map(|[longitude, latitude]| read_place(longitude, latitude));
        self.corners = corners.collect::<Outcome<_>>()?;
        let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
        for (longitude, latitude) in &self.corners {
            let (longitude, latitude) = (longitude.to_radians(), latitude.to_radians());
            x += latitude.cos() * longitude.cos();
            y += latitude.cos() * longitude.sin();
            z += latitude.sin();
        }
        self.center = (y.atan2(x).to_degrees(), z.atan2(x.hypot(y)).to_degrees());
        if self.center.1.abs() > LATITUDE_LIMIT {
            let ((west, south), (east, north)) = self.bounds();
            self.center = ((west + east) / 2.0, (south + north) / 2.0);
        }
        self.unit = 1.0;
        Ok(rest)
    }

    fn distance_inside(&self, place: Place) -> Option<f64> {
        let is_circle = self.by == b"BYRADIUS";
        if !is_circle && !self.holds(place) {
            return None;
        }
        let distance = distance(self.center, place);
        (!is_circle || distance <= self.reach.0).then_some(distance)
    }

    fn holds(&self, (longitude, latitude): Place) -> bool {
        match self.by {
            b"BYBOX" => {
                let place = (longitude, latitude);
                distance(place, (longitude, self.center.1)) <= self.reach.1
                    && distance(place, (self.center.0, latitude)) <= self.reach.0
            }
            _ => {
                let next = self.corners.iter().cycle().skip(1);
                let crossed = self.corners.iter().zip(next).filter(|(one, other)| {
                    let part = (latitude - one.1) / (other.1 - one.1);
                    (one.1 > latitude) != (other.1 > latitude)
                        && longitude < (other.0 - one.0) * part + one.0
                });
                crossed.count() % 2 == 1
            }
        }
    }

    fn bounds(&self) -> (Place, Place) {
        if !self.corners.is_empty() {
            let first = (f64::INFINITY, f64::INFINITY);
            let last = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            return self.corners.iter().fold((first, last), |(low, high), at| {
                let low = (at.0.min(low.0), at.1.min(low.1));
                (low, (at.0.max(high.0), at.1.max(high.1)))
            });
        }
        let degree = distance((0.0, 0.0), (0.0, 1.0));
        let (longitude, latitude) = self.center;
        let up = self.reach.1 / degree;
        let farthest = (latitude.abs() + up).min(90.0).to_radians();
        let half = (self.reach.0 / degree / 2.0).min(90.0).to_radians();
        let across = 2.0 * (half.sin() / farthest.cos()).min(1.0).asin().to_degrees();
        (
            (longitude - across, latitude - up),
            (longitude + across, latitude + up),
        )
    }

    fn halves(&self, (west, south): Place, (east, north): Place) -> u32 {
        let reach = match self.by {
            b"BYBOX" => self.reach.0.hypot(self.reach.1),
            b"BYPOLYGON" => {
                let edges = [(west, south), (west, north), (east, south), (east, north)];
                let reaches = edges.map(|edge| distance(self.center, edge));
                reaches.into_iter().fold(0.0, f64::max)
            }
            _ => self.reach.0,
        };
        let widened = COLD_LATITUDES.map(|latitude| self.center.1.abs() > latitude);
        let widened = widened.map(u32::from).iter().sum::<u32>();
        let halves = (HALF_TURN / reach).log2().min(MOST_HALVES.into()) as u32;
        let halves = halves.saturating_sub(widened).max(1);
        let (longitude, latitude) = self.center;
        let (west, east) = match self.by {
            b"BYPOLYGON" => (west, east),
            _ => {
                let farthest = (latitude.abs() + north - latitude).min(90.0).to_radians();
                let degree = distance((0.0, 0.0), (0.0, 1.0));
                let across = self.reach.0 / degree / farthest.cos();
                (longitude - across, longitude + across)
            }
        };
        let has_room = |low: f64, middle: f64, high: f64, limit: f64| {
            let last = (1 << halves) - 1;
            (1..last).contains(&number_of(middle, limit, halves))
                && is_near(&steps(low, middle, high, limit, halves))
        };
        let fits = has_room(west, longitude, east, LONGITUDE_LIMIT)
            && has_room(south, latitude, north, LATITUDE_LIMIT);
        if fits { halves } else { (halves - 1).max(1) }
    }

    fn ranges(&self) -> Vec<Range<f64>> {
        let (low, high) = self.bounds();
        let halves = self.halves(low, high);
        let low = (low.0 - MARGIN, (low.1 - MARGIN).max(-LATITUDE_LIMIT));
        let last = (LONGITUDE_LIMIT - MARGIN, LATITUDE_LIMIT - MARGIN);
        let high = (high.0 + MARGIN, (high.1 + MARGIN).min(last.1));
        let mut ranges = ranges_around(self.center, low, high, halves);
        let middle = (self.center.0.min(last.0), self.center.1.min(last.1));
        let holds_all = |halves: &u32| {
            let (columns, rows) = reach(middle, low, high, *halves);
            is_near(&columns) && is_near(&rows)
        };
        let wide = (1..=halves).rev().find(holds_all).unwrap_or(1);
        if wide < halves || middle != self.center {
            ranges.extend(ranges_around(middle, low, high, wide));
        }
        if low.0 < -LONGITUDE_LIMIT || high.0 > LONGITUDE_LIMIT || high.1 == last.1 {
            ranges.push(OUTSIDE..f64::INFINITY);
        }
        ranges
    }

    fn find<'b>(&self, set: &'b SortedSet) -> Vec<Found<'b>> {
        let ranges = self.ranges();
        let members = ranges.iter().enumerate().flat_map(|(number, range)| {
            let before = &ranges[..number];
            let is_new = move |score: &f64| !before.iter().any(|range| range.contains(score));
            let members = set.with_scores(range.clone());
            members.filter(move |(_, score)| is_new(score))
        });
        let found = members.filter_map(|(name, score)| {
            let place = center(score as u64);
            let distance = self.distance_inside(place)?;
            Some(Found {
                name,
                score,
                place,
                distance,
            })
        });
        let count = self.count.unwrap_or(usize::MAX);
        let enough = if self.any { count } else { usize::MAX };
        let mut found: Vec<_> = found.take(enough).collect();
        let nearest_first = (self.count.is_some() && !self.any).then_some(false);
        if let Some(reversed) = self.reversed.or(nearest_first) {
            found.sort_by(|one, other| one.distance.total_cmp(&other.distance));
            if reversed {
                found.reverse();
            }
        }
        found.truncate(count);
        found
    }

    fn copy(&self, found: &[Found]) -> SortedSet {
        let score = |found: &Found| match self.stores_distance {
            true => found.distance / self.unit,
            false => found.score,
        };
        let mut members: Vec<_> = found
            .iter()
            .map(|found| (found.name, score(found)))
            .collect();
        members.sort_unstable_by(|(one, first), (other, second)| {
            first.total_cmp(second).then(one.cmp(other))
        });
        SortedSet::from_sorted(&members)
    }

    fn write(&self, found: &[Found], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
        let extras = [self.with_distance, self.with_cell, self.with_place];
        let extras = extras.map(usize::from).iter().sum::<usize>();
        write!(replies, "*{}\r\n", found.len()).ok()?;
        for found in found {
            if extras > 0 {
                write!(replies, "*{}\r\n", 1 + extras).ok()?;
            }
            bulk(found.name, replies)?;
            if self.with_distance {
                let distance = show_distance(found.distance / self.unit);
                bulk(distance.as_bytes(), replies)?;
            }
            if self.with_cell {
                write!(replies, ":{}\r\n", found.score as u64).ok()?;
            }
            if self.with_place {
                write_place(Some(found.place), protocol, replies)?;
            }
        }
        Some(())
    }
}

fn number_of(at: f64, limit: f64, halves: u32) -> i64 {
    ((at + limit) / (limit * 2.0) * f64::from(1 << halves)).floor() as i64
}

fn steps(low: f64, middle: f64, high: f64, limit: f64, halves: u32) -> Steps {
    let [low, middle, high] = [low, middle, high].map(|at| number_of(at, limit, halves));
    low - middle..=(high - middle).max(0)
}

fn is_near(steps: &Steps) -> bool {
    *steps.start() >= -1 && *steps.end() <= 1
}

fn reach(middle: Place, low: Place, high: Place, halves: u32) -> (Steps, Steps) {
    (
        steps(low.0, middle.0, high.0, LONGITUDE_LIMIT, halves),
        steps(low.1, middle.1, high.1, LATITUDE_LIMIT, halves),
    )
}

fn ranges_around(middle: Place, low: Place, high: Place, halves: u32) -> Vec<Range<f64>> {
    let shift = 2 * (MOST_HALVES - halves);
    let first = cell(middle.0, middle.1) >> shift;
    let (columns, rows) = reach(middle, low, high, halves);
    let holds_all = is_near(&columns) && is_near(&rows);
    let mut ranges = Vec::with_capacity(STEPS.len());
    for (across, up) in STEPS {
        if holds_all && !(columns.contains(&across) && rows.contains(&up)) {
            continue;
        }
        let cell = beside(first, halves, across, up);
        let range = (cell << shift) as f64..((cell + 1) << shift) as f64;
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    ranges
}

fn is_free(chosen: &mut &'static [u8], option: &'static [u8]) -> bool {
    let is_free = chosen.is_empty() || *chosen == option;
    *chosen = option;
    is_free
}

fn find_member(name: &[u8], set: &SortedSet) -> Outcome<Place> {
    if set.len() == 0 {
        return Ok(Place::default());
    }
    let score = set.score(name).ok_or_else(|| {
        let name = shorten(name, usize::MAX);
        let name = String::from_utf8_lossy(&name);
        format!("-ERR member {name} does not exist\r\n")
    })?;
    Ok(center(score as u64))
}

pub fn run(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let Some(shards) = commands::find_shards(name, request) else {
        wrong_number(name, replies);
        return Some(());
    };
    keys::lock(shards.list().into_iter(), held)?;
    let source = &request[1 + usize::from(name == b"GEOSEARCHSTORE")];
    let mut stored = None;
    sorted_set::read(source, held, replies, |set, replies| {
        let search = match Search::read(name, request, set) {
            Ok(search) => search,
            Err(error) => {
                replies.extend(error.into_bytes());
                return Some(());
            }
        };
        let found = search.find(set);
        if let Some(target) = search.target {
            stored = Some((target.clone(), search.copy(&found)));
            return Some(());
        }
        search.write(&found, protocol, replies)
    })?;
    match stored {
        Some((target, set)) => sorted_set::put(target, set, held, replies),
        None => Some(()),
    }
}
