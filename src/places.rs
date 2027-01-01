use std::f64::consts::PI;

use crate::sorted_set::{NOT_A_FLOAT, read_score};

pub const LONGITUDE_LIMIT: f64 = 180.0;
pub const LATITUDE_LIMIT: f64 = 85.05112878;
const CELLS: f64 = (1u64 << 26) as f64;
const EARTH_RADIUS: f64 = 6372797.560856;
const EVERY_SECOND_BIT: u64 = 0x5555555555555555;

pub fn cell(longitude: f64, latitude: f64) -> u64 {
    let column = (longitude + LONGITUDE_LIMIT) / (LONGITUDE_LIMIT * 2.0) * CELLS;
    let row = (latitude + LATITUDE_LIMIT) / (LATITUDE_LIMIT * 2.0) * CELLS;
    spread(row as u64) | (spread(column as u64) << 1)
}

pub fn beside(cell: u64, halves: u32, across: i64, up: i64) -> u64 {
    let step = |number: u64, step: i64| match step {
        0 => number,
        _ => number.wrapping_add_signed(step) & ((1 << halves) - 1),
    };
    spread(step(gather(cell), up)) | (spread(step(gather(cell >> 1), across)) << 1)
}

pub fn center(cell: u64) -> (f64, f64) {
    let middle = |number: u64, limit: f64| {
        let edge = |number: u64| number as f64 / CELLS * (limit * 2.0) - limit;
        ((edge(number) + edge(number + 1)) / 2.0).clamp(-limit, limit)
    };
    (
        middle(gather(cell >> 1), LONGITUDE_LIMIT),
        middle(gather(cell), LATITUDE_LIMIT),
    )
}

fn spread(number: u64) -> u64 {
    let number = (number | (number << 16)) & 0x0000ffff0000ffff;
    let number = (number | (number << 8)) & 0x00ff00ff00ff00ff;
    let number = (number | (number << 4)) & 0x0f0f0f0f0f0f0f0f;
    let number = (number | (number << 2)) & 0x3333333333333333;
    (number | (number << 1)) & EVERY_SECOND_BIT
}

fn gather(number: u64) -> u64 {
    let number = number & EVERY_SECOND_BIT;
    let number = (number | (number >> 1)) & 0x3333333333333333;
    let number = (number | (number >> 2)) & 0x0f0f0f0f0f0f0f0f;
    let number = (number | (number >> 4)) & 0x00ff00ff00ff00ff;
    let number = (number | (number >> 8)) & 0x0000ffff0000ffff;
    (number | (number >> 16)) & 0x00000000ffffffff
}

pub fn distance(from: (f64, f64), to: (f64, f64)) -> f64 {
    let radians = |degrees: f64| degrees * (PI / 180.0);
    let (from_latitude, to_latitude) = (radians(from.1), radians(to.1));
    let across = ((radians(to.0) - radians(from.0)) / 2.0).sin();
    let along = ((to_latitude - from_latitude) / 2.0).sin();
    let part = along * along + from_latitude.cos() * to_latitude.cos() * across * across;
    2.0 * EARTH_RADIUS * part.sqrt().asin()
}

pub fn read_place(longitude: &[u8], latitude: &[u8]) -> Result<(f64, f64), String> {
    let place = read_score(longitude).zip(read_score(latitude));
    let (longitude, latitude) = place.ok_or(NOT_A_FLOAT)?;
    if longitude.abs() > LONGITUDE_LIMIT || latitude.abs() > LATITUDE_LIMIT {
        return Err(format!(
            "-ERR invalid longitude,latitude pair {longitude:.6},{latitude:.6}\r\n"
        ));
    }
    Ok((longitude, latitude))
}

pub fn read_unit(unit: &[u8]) -> Option<f64> {
    match unit.to_ascii_lowercase().as_slice() {
        b"m" => Some(1.0),
        b"km" => Some(1000.0),
        b"ft" => Some(0.3048),
        b"mi" => Some(1609.34),
        _ => None,
    }
}
