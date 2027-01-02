use std::fmt::NumBuffer;
use std::io::Write;
use std::mem;

use crate::places::{cell, center, distance, read_place, read_unit};
use crate::sorted_set::{self, SortedSet, read, write_score};
use crate::{Key, Locks, SYNTAX_ERROR, bulk, missing, wrong_number};

pub const NOT_A_UNIT: &str = "-ERR unsupported unit provided. please use M, KM, FT, MI\r\n";
const LETTERS: &[u8; 32] = b"0123456789bcdefghjkmnpqrstuvwxyz";

fn find(set: &SortedSet, name: &[u8]) -> Option<(f64, f64)> {
    Some(center(set.score(name)? as i128 as u64))
}

fn read_places(words: &mut [Key]) -> Result<Vec<Key>, String> {
    let is_option = |word: &Key| {
        let word = word.to_ascii_uppercase();
        matches!(word.as_slice(), b"NX" | b"XX" | b"CH")
    };
    let count = words.iter().take_while(|word| is_option(word)).count();
    let (options, places) = words.split_at_mut(count);
    let has = |name: &[u8]| options.iter().any(|word| word.eq_ignore_ascii_case(name));
    if places.len() % 3 != 0 || (has(b"NX") && has(b"XX")) {
        return Err(SYNTAX_ERROR.into());
    }
    let mut pairs = options.to_vec();
    for [longitude, latitude, name] in places.as_chunks_mut().0 {
        let (longitude, latitude) = read_place(longitude, latitude)?;
        let score = cell(longitude, latitude).to_string();
        pairs.extend([score.into_bytes().into(), mem::take(name)]);
    }
    Ok(pairs)
}

pub fn to_scores(request: &[Key]) -> Option<Vec<Key>> {
    let (start, words) = request.split_at_checked(2)?;
    let pairs = read_places(&mut words.to_vec()).ok()?;
    Some([start, &pairs].concat())
}

fn add(
    key: &[u8],
    words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match read_places(words) {
        Ok(mut pairs) => sorted_set::add(b"ZADD", key, &mut pairs, protocol, held, replies)?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn show_distance(distance: f64) -> String {
    let parts = (distance * 10000.0).round_ties_even() as u64;
    let (mut whole, mut rest) = (NumBuffer::new(), NumBuffer::new());
    let whole = (parts / 10000).format_into(&mut whole);
    let rest = (10000 + parts % 10000).format_into(&mut rest);
    [whole, ".", &rest[1..]].concat()
}

pub fn write_place(place: Option<(f64, f64)>, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let Some((longitude, latitude)) = place else {
        let reply: &[u8] = if protocol == 3 { b"_\r\n" } else { b"*-1\r\n" };
        replies.extend(reply);
        return Some(());
    };
    replies.extend(b"*2\r\n");
    [longitude, latitude].iter().try_for_each(|number| {
        let text = format!("{number:.17}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        write_score(text, protocol, replies)
    })
}

fn hash((longitude, latitude): (f64, f64)) -> Vec<u8> {
    let parts = [(longitude + 180.0) / 360.0, (latitude + 90.0) / 180.0];
    let parts = parts.map(|part| (part * f64::from(1 << 26)) as usize);
    let bit = |place: usize| (parts[place % 2] >> (25 - place / 2)) & 1;
    let letters = (0..50).step_by(5).map(|start| {
        let number = (start..start + 5).fold(0, |number, place| number * 2 + bit(place));
        LETTERS[number]
    });
    letters.chain(*b"0").collect()
}

fn write_distance(
    key: &[u8],
    names: [&Key; 2],
    unit: f64,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    read(key, held, replies, |set, replies| {
        let [from, to] = names.map(|name| find(set, name));
        let Some((from, to)) = from.zip(to) else {
            missing(protocol, replies);
            return Some(());
        };
        bulk(show_distance(distance(from, to) / unit).as_bytes(), replies)
    })
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"GEOADD", [_, key, words @ ..]) if words.len() > 2 => {
            add(key, words, protocol, held, replies)?
        }
        (b"GEOPOS", [_, key, names @ ..]) => read(key, held, replies, |set, replies| {
            write!(replies, "*{}\r\n", names.len()).ok()?;
            let mut places = names.iter().map(|name| find(set, name));
            places.try_for_each(|place| write_place(place, protocol, replies))
        })?,
        (b"GEOHASH", [_, key, names @ ..]) => read(key, held, replies, |set, replies| {
            write!(replies, "*{}\r\n", names.len()).ok()?;
            names.iter().try_for_each(|name| match find(set, name) {
                Some(place) => bulk(&hash(place), replies),
                None => {
                    missing(protocol, replies);
                    Some(())
                }
            })
        })?,
        (b"GEODIST", [_, _, _, _, _, _, ..]) => replies.extend(SYNTAX_ERROR.as_bytes()),
        (b"GEODIST", [_, key, from, to, unit @ ..]) => {
            match unit.first().map_or(Some(1.0), |unit| read_unit(unit)) {
                Some(unit) => write_distance(key, [from, to], unit, protocol, held, replies)?,
                None => replies.extend(NOT_A_UNIT.as_bytes()),
            }
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
