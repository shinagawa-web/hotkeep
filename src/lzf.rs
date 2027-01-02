use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::{Outcome, valkey_writer::write_length};

pub const SETTING: &str = "rdbcompression";
pub const CHOICES: [&str; 5] = ["no", "yes", "lzf", "lz4", "zstd"];
const BAD_CHOICE: &str = "argument(s) must be one of the following: no, yes, lzf, lz4, zstd";
const MARK: u8 = 0xc3;
const LONGEST_PLAIN: usize = 20;
const LEAST_SAVED: usize = 5;
const LONGEST_RUN: usize = 32;
const SHORTEST_MATCH: usize = 3;
const LONGEST_MATCH: usize = 264;
const LONGEST_IN_ONE_BYTE: usize = 8;
const FARTHEST: usize = 0x2000;
const MOST_PLACES: usize = 1 << 13;
const MIXER: u32 = 0x9e37_79b1;

static CHOSEN: AtomicUsize = AtomicUsize::new(0);

pub fn read_choice(text: &[u8]) -> Outcome<usize> {
    let is_one = |choice: &str| text.eq_ignore_ascii_case(choice.as_bytes());
    let place = CHOICES.into_iter().position(is_one);
    place.ok_or(BAD_CHOICE)
}

pub fn choose(choice: usize) {
    CHOSEN.store(choice, Relaxed);
}

pub fn show() -> String {
    CHOICES[CHOSEN.load(Relaxed)].into()
}

pub fn write_packed(text: &[u8], bytes: &mut Vec<u8>) -> bool {
    if text.len() <= LONGEST_PLAIN || CHOSEN.load(Relaxed) == 0 {
        return false;
    }
    let Some(packed) = pack(text) else {
        return false;
    };
    bytes.push(MARK);
    write_length(packed.len() as u64, bytes);
    write_length(text.len() as u64, bytes);
    bytes.extend(packed);
    true
}

fn pack(text: &[u8]) -> Option<Vec<u8>> {
    let most = text.len() - LEAST_SAVED;
    let mut packed = Vec::with_capacity(text.len());
    let mut places = vec![0_u16; text.len().next_power_of_two().min(MOST_PLACES)];
    let shift = u32::BITS - places.len().ilog2();
    let (mut done, mut place) = (0, 1);
    while let Some([first, second, third, ..]) = text.get(place..place + SHORTEST_MATCH) {
        let three = u32::from_le_bytes([*first, *second, *third, 0]);
        let slot = &mut places[(three.wrapping_mul(MIXER) >> shift) as usize];
        let distance = usize::from((place as u16).wrapping_sub(*slot));
        *slot = place as u16;
        let length = count_same(text, place, distance);
        if length < SHORTEST_MATCH {
            place += 1;
            continue;
        }
        write_plain(&text[done..place], &mut packed);
        write_match(distance - 1, length, &mut packed);
        place += length;
        done = place;
        if packed.len() > most {
            return None;
        }
    }
    (packed.len() + text.len() - done < most).then_some(())?;
    write_plain(&text[done..], &mut packed);
    (packed.len() <= most).then_some(packed)
}

fn count_same(text: &[u8], place: usize, distance: usize) -> usize {
    if !(1..=FARTHEST.min(place)).contains(&distance) {
        return 0;
    }
    let (early, late) = (&text[place - distance..], &text[place..]);
    let late = &late[..late.len().min(LONGEST_MATCH)];
    let (blocks, _) = late.as_chunks::<8>();
    let pairs = blocks.iter().zip(early.as_chunks::<8>().0);
    let same = 8 * pairs.take_while(|(one, other)| one == other).count();
    let rest = late[same..].iter().zip(&early[same..]);
    same + rest.take_while(|(one, other)| one == other).count()
}

fn write_plain(text: &[u8], packed: &mut Vec<u8>) {
    for run in text.chunks(LONGEST_RUN) {
        packed.push(run.len() as u8 - 1);
        packed.extend(run);
    }
}

fn write_match(distance: usize, length: usize, packed: &mut Vec<u8>) {
    let [high, low] = (distance as u16).to_be_bytes();
    if length <= LONGEST_IN_ONE_BYTE {
        packed.extend([(length as u8 - 2) << 5 | high, low]);
    } else {
        packed.extend([0xe0 | high, (length - LONGEST_IN_ONE_BYTE - 1) as u8, low]);
    }
}
