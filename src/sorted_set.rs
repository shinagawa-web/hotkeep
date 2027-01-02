use std::fmt::NumBuffer;
use std::io::Write;
use std::iter::{from_fn, once};
use std::mem;
use std::ops::Range;

use crate::counts;
use crate::{
    FEWEST_WITH_ROOM, Group, Key, Locks, NEVER, NOT_A_COUNT, NOT_A_NUMBER, Outcome, Packed, Row,
    Rows, SYNTAX_ERROR, Spot, Value, WRONG_TYPE, allocated, blocking, bulk, change_group,
    find_range, hash_key, hash_member, lock_all, lock_shard, missing, parse_number, read_positions,
    scan, sorted_set_algebra,
};

const SORTED_SET_MEMORY: usize = 80;
const BLOCK_LIMIT: usize = 512;
const SCORE_ROOM: &[u8] = &[0; 8];
const LARGEST_WHOLE: u64 = 1 << 62;
const MANY_REMOVED: usize = 32;
const NO_LIMIT: (usize, usize) = (0, usize::MAX);

pub const NOT_A_FLOAT: &str = "-ERR value is not a valid float\r\n";
const NOT_A_LIMIT: &str = "-ERR min or max is not a float\r\n";
const NOT_A_NAME: &str = "-ERR min or max not valid string range item\r\n";
const LIMIT_ALONE: &str = "-ERR syntax error, LIMIT is only supported in combination with \
    either BYSCORE or BYLEX\r\n";
const SCORES_BY_NAME: &str =
    "-ERR syntax error, WITHSCORES not supported in combination with BYLEX\r\n";
const NOT_A_SCORE: &str = "-ERR resulting score is not a number (NaN)\r\n";
const NX_AND_XX: &str = "-ERR XX and NX options at the same time are not compatible\r\n";
const GT_LT_NX: &str = "-ERR GT, LT, and/or NX options at the same time are not compatible\r\n";
const ONE_PAIR: &str = "-ERR INCR option supports a single increment-element pair\r\n";

#[derive(Clone)]
struct Scored {
    name: Key,
    score: f64,
    hash: u32,
}

#[derive(Clone, Copy)]
struct Place {
    rounded: f32,
    position: u32,
}

#[derive(Clone)]
pub enum SortedSet {
    Small(Packed),
    Large(Box<LargeSortedSet>),
}

pub struct LargeSortedSet {
    members: Rows<Scored>,
    blocks: Vec<Vec<Place>>,
    memory: usize,
}

#[derive(Default)]
struct AddOptions {
    nx: bool,
    xx: bool,
    gt: bool,
    lt: bool,
    ch: bool,
    incr: bool,
}

enum Limit<'a> {
    Start,
    End,
    Score(f64, bool),
    Name(&'a [u8], bool),
}

type Limits<'a> = (Limit<'a>, Limit<'a>);

#[derive(PartialEq)]
enum By {
    Position,
    Score,
    Name,
}

enum Wanted<'a> {
    First(usize),
    Positions((i64, i64)),
    Between(Limits<'a>, (i64, i64)),
}

struct Selection<'a> {
    wanted: Wanted<'a>,
    reversed: bool,
    with_scores: bool,
    in_pairs: bool,
    needs_key: bool,
}

impl Limit<'_> {
    fn allows(&self, name: &[u8], is_least: bool) -> bool {
        match *self {
            Limit::Name(limit, is_open) => before(limit, is_open == is_least)(name) != is_least,
            Limit::End => !is_least,
            _ => is_least,
        }
    }
}

impl Row for Scored {
    fn key(&self) -> &[u8] {
        &self.name
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl AddOptions {
    fn apply(&self, before: Option<f64>, score: f64) -> Outcome<Option<(f64, bool)>> {
        if (self.nx && before.is_some()) || (self.xx && before.is_none()) {
            return Ok(None);
        }
        let after = match before {
            Some(before) if self.incr => before + score,
            _ => score,
        };
        if after.is_nan() {
            return Err(NOT_A_SCORE);
        }
        if before.is_some_and(|before| (self.gt && after <= before) || (self.lt && after >= before))
        {
            return Ok(None);
        }
        Ok(Some((after, before != Some(after))))
    }
}

impl Default for SortedSet {
    fn default() -> Self {
        SortedSet::Small(Packed::default())
    }
}

impl SortedSet {
    pub fn len(&self) -> usize {
        match self {
            SortedSet::Small(packed) => packed.len() / 2,
            SortedSet::Large(large) => large.members.items.len(),
        }
    }

    pub fn memory(&self) -> usize {
        match self {
            SortedSet::Small(packed) => packed.memory(),
            SortedSet::Large(large) => large.memory(),
        }
    }

    pub fn score(&self, name: &[u8]) -> Option<f64> {
        match self {
            SortedSet::Small(packed) => Some(score_at(packed, packed.locate::<2>(name)?)),
            SortedSet::Large(large) => Some(large.members.items[large.find(name)?].score),
        }
    }

    pub fn member(&self, position: usize) -> Option<(&[u8], f64)> {
        match self {
            SortedSet::Small(packed) => pairs(packed).nth(position),
            SortedSet::Large(large) => {
                let member = large.members.items.get(position)?;
                Some((&member.name, member.score))
            }
        }
    }

    pub fn members(&self) -> Box<dyn Iterator<Item = (&[u8], f64)> + '_> {
        match self {
            SortedSet::Small(packed) => Box::new(pairs(packed)),
            SortedSet::Large(large) => {
                let members = large.members.items.iter();
                Box::new(members.map(|member| (&*member.name, member.score)))
            }
        }
    }

    pub fn in_order(&self) -> Box<dyn Iterator<Item = (&[u8], f64)> + '_> {
        match self {
            SortedSet::Small(packed) => Box::new(pairs(packed)),
            SortedSet::Large(large) => Box::new(large.in_order(0..self.len())),
        }
    }

    pub fn with_scores(&self, scores: Range<f64>) -> Box<dyn Iterator<Item = (&[u8], f64)> + '_> {
        self.in_range(
            self.rank_of_score(scores.start, false)..self.rank_of_score(scores.end, false),
        )
    }

    fn in_range(&self, range: Range<usize>) -> Box<dyn Iterator<Item = (&[u8], f64)> + '_> {
        match self {
            SortedSet::Small(packed) => Box::new(pairs_from(packed, range.start).take(range.len())),
            SortedSet::Large(large) => Box::new(large.in_order(range)),
        }
    }

    pub fn from_sorted(members: &[(&[u8], f64)]) -> SortedSet {
        let scores: Vec<_> = members
            .iter()
            .map(|(_, score)| score.to_le_bytes())
            .collect();
        let pairs = members.iter().zip(&scores);
        let entries = pairs.flat_map(|((name, score), bytes)| [*name, &bytes[zeros(*score)..]]);
        let entries: Vec<_> = entries.collect();
        let mut packed = Packed::default();
        if packed.has_room(&entries) || packed.widen_for(&entries) {
            packed.insert(0, &entries);
            return SortedSet::Small(packed);
        }
        let mut large = LargeSortedSet::default();
        for (name, score) in members {
            large.insert((*name).into(), *score, hash_member(name));
        }
        SortedSet::Large(Box::new(large))
    }

    pub fn pop(
        &mut self,
        count: usize,
        reversed: bool,
        in_pairs: bool,
        protocol: i64,
        replies: &mut Vec<u8>,
    ) -> Option<Vec<Key>> {
        let selection = Selection {
            wanted: Wanted::First(count),
            reversed,
            with_scores: true,
            in_pairs,
            needs_key: false,
        };
        let range = self.select(&selection);
        self.write(range.clone(), &selection, protocol, replies)?;
        Some(self.remove_range(range))
    }

    fn rank(&self, name: &[u8]) -> Option<usize> {
        match self {
            SortedSet::Small(packed) => Some(packed.find::<2>(name)? / 2),
            SortedSet::Large(large) => Some(large.rank(large.place_of(large.find(name)?))),
        }
    }

    fn rank_of_score(&self, score: f64, after_equal: bool) -> usize {
        let is_before = before(score, after_equal);
        match self {
            SortedSet::Small(packed) => {
                packed.pairs_before(|_, bytes, length| is_before(last_score(bytes, length)))
            }
            SortedSet::Large(large) => {
                large.rank(large.find_place(score, |member| is_before(member.score)))
            }
        }
    }

    fn rank_of_name(&self, name: &[u8], after_equal: bool) -> usize {
        let is_before = before(name, after_equal);
        match self {
            SortedSet::Small(packed) => packed.pairs_before(|other, _, _| is_before(other)),
            SortedSet::Large(large) => large.rank(
                large.search(|place| is_before(&large.members.items[place.position as usize].name)),
            ),
        }
    }

    fn rank_of_limit(&self, limit: &Limit, is_least: bool) -> usize {
        match *limit {
            Limit::Start => 0,
            Limit::End => self.len(),
            Limit::Score(score, is_open) => self.rank_of_score(score, is_open == is_least),
            Limit::Name(name, is_open) => self.rank_of_name(name, is_open == is_least),
        }
    }

    pub fn with_room(count: usize) -> Self {
        if count < FEWEST_WITH_ROOM {
            return SortedSet::default();
        }
        SortedSet::Large(Box::new(LargeSortedSet {
            members: Rows::with_room(count),
            ..LargeSortedSet::default()
        }))
    }

    fn reserve(&mut self, added: &[Key], scores: &[f64]) {
        if let SortedSet::Small(packed) = self
            && packed.len() == 0
        {
            let names = added.iter().skip(1).step_by(2).zip(scores);
            let entries = names.flat_map(|(name, score)| [name, &SCORE_ROOM[zeros(*score)..]]);
            packed.reserve(&entries.collect::<Vec<_>>());
        }
    }

    fn add(
        &mut self,
        name: &mut Key,
        score: f64,
        options: &AddOptions,
    ) -> Outcome<Option<(f64, bool)>> {
        let packed = match self {
            SortedSet::Small(packed) => packed,
            SortedSet::Large(large) => return large.add(name, score, options),
        };
        let found = packed.locate::<2>(name);
        let added = [name, SCORE_ROOM];
        if found.is_some() || packed.has_room(&added) || packed.widen_for(&added) {
            return add_to_packed(packed, found, name, score, options);
        }
        let mut large = LargeSortedSet::default();
        for (name, score) in pairs(packed) {
            large.insert(name.into(), score, hash_member(name));
        }
        let added = large.add(name, score, options);
        *self = SortedSet::Large(Box::new(large));
        added
    }

    pub fn put(&mut self, name: &mut Key, score: f64) -> Option<()> {
        let added = self.add(name, score, &AddOptions::default());
        added.ok().map(drop)
    }

    fn remove(&mut self, name: &[u8]) -> Option<Key> {
        match self {
            SortedSet::Small(packed) => {
                packed.remove(packed.find::<2>(name)?, 2);
                Some(Key::default())
            }
            SortedSet::Large(large) => large.remove(name),
        }
    }

    fn remove_range(&mut self, range: Range<usize>) -> Vec<Key> {
        match self {
            SortedSet::Small(packed) => {
                packed.remove(range.start * 2, range.len() * 2);
                range.map(|_| Key::default()).collect()
            }
            SortedSet::Large(large) if range.len() * MANY_REMOVED < large.members.items.len() => {
                large.remove_each(range)
            }
            SortedSet::Large(large) => large.remove_together(range),
        }
    }

    fn copy(&self, range: Range<usize>) -> Option<SortedSet> {
        let mut copy = SortedSet::default();
        match self {
            SortedSet::Small(packed) if packed.is_short() => {
                let mut packed = packed.clone();
                packed.remove(range.end * 2, packed.len() - range.end * 2);
                packed.remove(0, range.start * 2);
                copy = SortedSet::Small(packed);
            }
            _ => {
                for (name, score) in self.in_range(range) {
                    copy.put(&mut name.into(), score)?;
                }
            }
        }
        Some(copy)
    }

    fn has_mixed_scores(&self) -> bool {
        let first = self.in_order().next();
        first.is_some_and(|(_, score)| self.rank_of_score(score, true) < self.len())
    }

    fn walk_names(&self, limits: &Limits, reversed: bool, limit: (usize, usize)) -> Range<usize> {
        match self {
            SortedSet::Small(packed) => {
                let names: Vec<_> = pairs(packed).map(|(name, _)| name).collect();
                find_names(names.iter().copied(), limits, reversed, limit)
            }
            SortedSet::Large(large) => find_names(large.names(), limits, reversed, limit),
        }
    }

    fn between(
        &self,
        limits: &Limits,
        reversed: bool,
        (skipped, count): (usize, usize),
    ) -> Range<usize> {
        let (least, most) = limits;
        if allow_nothing(limits) {
            return 0..0;
        }
        if !matches!(least, Limit::Score(..)) && self.has_mixed_scores() {
            return self.walk_names(limits, reversed, (skipped, count));
        }
        let end = self.rank_of_limit(most, false);
        let start = self.rank_of_limit(least, true).min(end);
        let Range { start, end } = self.turn(start..end, reversed);
        let start = start.saturating_add(skipped).min(end);
        start..start.saturating_add(count).min(end)
    }

    fn turn(&self, range: Range<usize>, reversed: bool) -> Range<usize> {
        if reversed {
            self.len() - range.end..self.len() - range.start
        } else {
            range
        }
    }

    fn select(&self, selection: &Selection) -> Range<usize> {
        let length = self.len();
        let range = match &selection.wanted {
            Wanted::First(count) => 0..length.min(*count),
            Wanted::Positions(positions) => find_range(*positions, length),
            Wanted::Between(limits, (skipped, count)) => {
                let skipped = usize::try_from(*skipped).unwrap_or(usize::MAX);
                let count = usize::try_from(*count).unwrap_or(usize::MAX);
                self.between(limits, selection.reversed, (skipped, count))
            }
        };
        self.turn(range, selection.reversed)
    }

    pub fn walk(
        &self,
        from: u32,
        count: usize,
        mut show: impl FnMut(&[u8], &[u8]) -> Option<()>,
    ) -> Option<u64> {
        let mut show = |name: &[u8], score| with_text(score, |text| show(name, text.as_bytes()));
        match self {
            SortedSet::Small(packed) => {
                pairs(packed).try_for_each(|(name, score)| show(name, score))?;
                Some(0)
            }
            SortedSet::Large(large) => {
                let show = |_, member: &Scored| show(&member.name, member.score);
                let (next, _) = large.members.walk(from, count, show)?;
                Some(next % (1 << 32))
            }
        }
    }

    fn write(
        &self,
        range: Range<usize>,
        selection: &Selection,
        protocol: i64,
        replies: &mut Vec<u8>,
    ) -> Option<()> {
        let is_flat = selection.with_scores && !selection.in_pairs;
        let length = range.len() * (1 + usize::from(is_flat));
        write!(replies, "*{length}\r\n").ok()?;
        match self {
            SortedSet::Small(packed) => {
                let members = pairs_from(packed, range.start).take(range.len());
                write_members(members, selection, protocol, replies)
            }
            SortedSet::Large(large) => {
                write_members(large.in_order(range), selection, protocol, replies)
            }
        }
    }
}

impl Default for LargeSortedSet {
    fn default() -> Self {
        LargeSortedSet {
            members: Rows::default(),
            blocks: vec![Vec::new()],
            memory: 0,
        }
    }
}

impl Clone for LargeSortedSet {
    fn clone(&self) -> Self {
        let rooms = |blocks: &[Vec<Place>]| blocks.iter().map(room).sum::<usize>();
        let blocks = self.blocks.clone();
        LargeSortedSet {
            members: self.members.clone(),
            memory: self.memory - rooms(&self.blocks) + rooms(&blocks),
            blocks,
        }
    }
}

impl LargeSortedSet {
    fn memory(&self) -> usize {
        SORTED_SET_MEMORY + self.members.room() + room(&self.blocks) + self.memory
    }

    fn find(&self, name: &[u8]) -> Option<usize> {
        self.members.find(hash_member(name), name)
    }

    fn in_order(&self, range: Range<usize>) -> impl Iterator<Item = (&[u8], f64)> {
        let order = self.blocks.iter().flatten();
        order.skip(range.start).take(range.len()).map(|place| {
            let member = &self.members.items[place.position as usize];
            (&*member.name, member.score)
        })
    }

    fn names(&self) -> impl DoubleEndedIterator<Item = &[u8]> + Clone {
        let order = self.blocks.iter().flatten();
        order.map(|place| &*self.members.items[place.position as usize].name)
    }

    fn find_place(&self, score: f64, is_before: impl Fn(&Scored) -> bool) -> (usize, usize) {
        let rounded = score as f32;
        self.search(|place| {
            place.rounded < rounded
                || (place.rounded == rounded
                    && is_before(&self.members.items[place.position as usize]))
        })
    }

    fn search(&self, is_before: impl Fn(&Place) -> bool) -> (usize, usize) {
        let last = self.blocks.len() - 1;
        let block =
            self.blocks[..last].partition_point(|block| block.last().is_some_and(&is_before));
        (block, self.blocks[block].partition_point(is_before))
    }

    fn place_of(&self, position: usize) -> (usize, usize) {
        let member = &self.members.items[position];
        self.find_place(member.score, |other| {
            (other.score, &other.name) < (member.score, &member.name)
        })
    }

    fn rank(&self, (block, place): (usize, usize)) -> usize {
        self.blocks[..block].iter().map(Vec::len).sum::<usize>() + place
    }

    fn place_at(&self, mut rank: usize) -> (usize, usize) {
        let mut block = 0;
        while block + 1 < self.blocks.len() && rank >= self.blocks[block].len() {
            rank -= self.blocks[block].len();
            block += 1;
        }
        (block, rank)
    }

    fn change_block(&mut self, block: usize, change: impl FnOnce(&mut Vec<Place>)) {
        let block = &mut self.blocks[block];
        self.memory -= room(block);
        change(block);
        self.memory += room(block);
    }

    fn put_in_order(&mut self, position: usize) {
        let (block, place) = self.place_of(position);
        let added = Place {
            rounded: self.members.items[position].score as f32,
            position: position as u32,
        };
        self.change_block(block, |block| {
            grow(block);
            block.insert(place, added);
        });
        let length = self.blocks[block].len();
        if length >= BLOCK_LIMIT.max(self.blocks.len()) {
            let mut second = Vec::new();
            self.change_block(block, |block| {
                second = block.split_off(length / 2);
                block.shrink_to_fit();
            });
            self.memory += room(&second);
            grow(&mut self.blocks);
            self.blocks.insert(block + 1, second);
        }
    }

    fn take_from_order(&mut self, (block, place): (usize, usize)) {
        self.change_block(block, |block| {
            block.remove(place);
            shrink(block);
        });
        if self.blocks[block].is_empty() && self.blocks.len() > 1 {
            self.memory -= room(&self.blocks.remove(block));
            shrink(&mut self.blocks);
        }
    }

    fn add(
        &mut self,
        name: &mut Key,
        score: f64,
        options: &AddOptions,
    ) -> Outcome<Option<(f64, bool)>> {
        let hash = hash_member(name);
        let found = self.members.find(hash, name);
        let before = found.map(|position| self.members.items[position].score);
        let added = options.apply(before, score)?;
        if let Some((after, true)) = added {
            let score = after + 0.0;
            if let Some(position) = found {
                self.take_from_order(self.place_of(position));
                self.members.items[position].score = score;
                self.put_in_order(position);
            } else {
                self.insert(mem::take(name), score, hash);
            }
        }
        Ok(added)
    }

    fn insert(&mut self, name: Key, score: f64, hash: u32) {
        self.memory += allocated(name.len());
        self.members.push(Scored { name, score, hash });
        self.put_in_order(self.members.items.len() - 1);
    }

    fn remove(&mut self, name: &[u8]) -> Option<Key> {
        let position = self.find(name)?;
        Some(self.remove_at(self.place_of(position)))
    }

    fn remove_at(&mut self, place: (usize, usize)) -> Key {
        let position = self.blocks[place.0][place.1].position as usize;
        let (block, moved) = self.place_of(self.members.items.len() - 1);
        self.blocks[block][moved].position = position as u32;
        self.take_from_order(place);
        let member = self.members.remove_at(position);
        self.members.shrink();
        self.memory -= allocated(member.name.len());
        member.name
    }

    fn remove_each(&mut self, range: Range<usize>) -> Vec<Key> {
        let mut place = self.place_at(range.start);
        let remove_next = |_| {
            if place.1 == self.blocks[place.0].len() {
                place = (place.0 + 1, 0);
            }
            self.remove_at(place)
        };
        range.map(remove_next).collect()
    }

    fn remove_together(&mut self, range: Range<usize>) -> Vec<Key> {
        let positions = self.take_range_from_order(range);
        let (removed, moved) = self.members.remove_many(&positions);
        self.follow_moved(&moved);
        let names = removed.into_iter().map(|member| member.name);
        let names: Vec<_> = names.collect();
        self.memory -= names
            .iter()
            .map(|name| allocated(name.len()))
            .sum::<usize>();
        names
    }

    fn take_range_from_order(&mut self, range: Range<usize>) -> Vec<u32> {
        let mut positions = Vec::with_capacity(range.len());
        let (mut block, mut start) = self.place_at(range.start);
        while positions.len() < range.len() {
            let left = range.len() - positions.len();
            self.change_block(block, |block| {
                let end = block.len().min(start + left);
                positions.extend(block.drain(start..end).map(|place| place.position));
                shrink(block);
            });
            (block, start) = (block + 1, 0);
        }
        self.drop_empty_blocks();
        positions
    }

    fn drop_empty_blocks(&mut self) {
        self.blocks.retain(|block| {
            let is_empty = block.is_empty();
            self.memory -= if is_empty { room(block) } else { 0 };
            !is_empty
        });
        if self.blocks.is_empty() {
            self.blocks.push(Vec::new());
        }
        shrink(&mut self.blocks);
    }

    fn follow_moved(&mut self, moved: &[u32]) {
        let kept = self.members.items.len();
        for place in self.blocks.iter_mut().flatten() {
            let position = place.position as usize;
            if position >= kept {
                place.position = moved[position - kept];
            }
        }
    }
}

fn before<T: PartialOrd>(wanted: T, after_equal: bool) -> impl Fn(T) -> bool {
    move |other| other < wanted || (after_equal && other == wanted)
}

fn allow_nothing(limits: &Limits) -> bool {
    match *limits {
        (Limit::Name(least, is_open), Limit::Name(most, ends_open)) => {
            least > most || (least == most && (is_open || ends_open))
        }
        _ => false,
    }
}

fn find_names<'a>(
    names: impl DoubleEndedIterator<Item = &'a [u8]> + Clone,
    limits: &Limits,
    reversed: bool,
    limit: (usize, usize),
) -> Range<usize> {
    let (least, most) = limits;
    let is_after = |name: &&[u8]| least.allows(name, true);
    let is_before = |name: &&[u8]| most.allows(name, false);
    let (first, last) = (names.clone().next(), names.clone().next_back());
    if !last.is_some_and(|name| is_after(&name)) || !first.is_some_and(|name| is_before(&name)) {
        0..0
    } else if reversed {
        find_run(names.rev(), is_before, is_after, limit)
    } else {
        find_run(names, is_after, is_before, limit)
    }
}

fn find_run<'a>(
    mut names: impl Iterator<Item = &'a [u8]>,
    starts: impl Fn(&&[u8]) -> bool,
    goes_on: impl Fn(&&[u8]) -> bool,
    (skipped, count): (usize, usize),
) -> Range<usize> {
    let start = names.by_ref().enumerate().find(|(_, name)| starts(name));
    let Some((start, name)) = start.filter(|(_, name)| goes_on(name)) else {
        return 0..0;
    };
    let rest = once(name).chain(names).skip(skipped);
    match rest.take(count).take_while(goes_on).count() {
        0 => 0..0,
        found => start + skipped..start + skipped + found,
    }
}

fn pairs(packed: &Packed) -> impl Iterator<Item = (&[u8], f64)> {
    pairs_from(packed, 0)
}

fn pairs_from(packed: &Packed, first: usize) -> impl Iterator<Item = (&[u8], f64)> {
    let mut entries = packed.entries(first * 2);
    from_fn(move || Some((entries.next()?, from_bytes(entries.next()?))))
}

fn from_bytes(bytes: &[u8]) -> f64 {
    let shorter = |_| {
        let add = |bits, byte: &u8| (bits >> 8) | (u64::from(*byte) << 56);
        f64::from_bits(bytes.iter().fold(0, add))
    };
    bytes.try_into().map_or_else(shorter, f64::from_le_bytes)
}

fn last_score(bytes: &[u8], length: usize) -> f64 {
    let Some(last) = bytes.last_chunk() else {
        return from_bytes(&bytes[bytes.len() - length..]);
    };
    let unused = 64 - 8 * length as u32;
    let kept = u64::MAX.checked_shl(unused).unwrap_or(0);
    f64::from_bits(u64::from_le_bytes(*last) & kept)
}

fn zeros(score: f64) -> usize {
    score.to_bits().trailing_zeros() as usize / 8
}

fn score_at(packed: &Packed, pair: Spot) -> f64 {
    from_bytes(packed.value(pair))
}

fn add_to_packed(
    packed: &mut Packed,
    found: Option<Spot>,
    name: &[u8],
    score: f64,
    options: &AddOptions,
) -> Outcome<Option<(f64, bool)>> {
    let before = found.map(|pair| score_at(packed, pair));
    let added = options.apply(before, score)?;
    if let Some((after, true)) = added {
        let score = after + 0.0;
        let bytes = &score.to_le_bytes()[zeros(score)..];
        let is_before = |other: &[u8], bytes: &[u8], length| {
            (last_score(bytes, length), other) <= (score, name)
        };
        match found {
            Some(pair) => {
                let place = if before < Some(score) {
                    packed.place_after(pair, is_before)
                } else {
                    packed.place_before(pair, is_before)
                };
                packed.move_pair(pair, place, [name, bytes]);
            }
            None => packed.insert(packed.pairs_before(is_before) * 2, &[name, bytes]),
        }
    }
    Ok(added)
}

fn write_members<'a>(
    mut members: impl Iterator<Item = (&'a [u8], f64)>,
    selection: &Selection,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let write_member = |(name, score)| {
        if selection.in_pairs {
            replies.extend(b"*2\r\n");
        }
        bulk(name, replies)?;
        if selection.with_scores {
            reply_score(Some(score), protocol, replies)?;
        }
        Some(())
    };
    if selection.reversed {
        let members = members.collect::<Vec<_>>();
        members.into_iter().rev().try_for_each(write_member)
    } else {
        members.try_for_each(write_member)
    }
}

fn room<T>(list: &Vec<T>) -> usize {
    allocated(list.capacity() * size_of::<T>())
}

fn grow<T>(list: &mut Vec<T>) {
    if list.len() == list.capacity() {
        list.reserve_exact(list.len() / 4 + 1);
    }
}

fn shrink<T>(list: &mut Vec<T>) {
    if list.len() < list.capacity() / 4 {
        list.shrink_to(list.len() * 2);
    }
}

pub fn add(
    name: &[u8],
    key: &[u8],
    words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (options, scores, pairs) = match read_pairs(name, words) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let new = (!options.xx).then_some((|| Group::SortedSet(SortedSet::default())) as fn() -> Group);
    let added = change_group(key, new, held, |group| {
        let Group::SortedSet(set) = group else {
            return Err(WRONG_TYPE);
        };
        set.reserve(pairs, &scores);
        let before = set.len();
        let mut changes = 0;
        let mut last = None;
        for ([_, name], score) in pairs.as_chunks_mut().0.iter_mut().zip(scores) {
            let added = set.add(name, score, &options)?;
            changes += usize::from(added.is_some_and(|(_, is_changed)| is_changed));
            last = added.map(|(score, _)| score);
        }
        let new = set.len() - before;
        let count = if options.ch { changes } else { new };
        Ok(((last, count), changes))
    })?;
    match added.map(Option::unwrap_or_default) {
        Ok((score, _)) if options.incr => reply_score(score, protocol, replies)?,
        Ok((_, count)) => replies.extend(format!(":{count}\r\n").into_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn remove(key: &[u8], names: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    take(key, held, replies, |set| {
        let removed = names.iter().filter_map(|name| set.remove(name));
        removed.collect()
    })
}

fn remove_between(
    key: &[u8],
    limits: Outcome<Limits>,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match limits {
        Ok(limits) => take(key, held, replies, |set| {
            set.remove_range(set.between(&limits, false, NO_LIMIT))
        })?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn remove_positions(
    key: &[u8],
    first: &[u8],
    last: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match read_positions(first, last) {
        Some(positions) => take(key, held, replies, |set| {
            set.remove_range(find_range(positions, set.len()))
        })?,
        None => replies.extend(NOT_A_NUMBER.as_bytes()),
    }
    Some(())
}

pub fn pop(
    name: &[u8],
    key: &[u8],
    count: Option<&Key>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let Some(wanted) = count.map_or(Some(1), |count| parse_number(count, 0..=i64::MAX)) else {
        replies.extend(NOT_A_COUNT.as_bytes());
        return Some(());
    };
    let reversed = name == b"ZPOPMAX";
    let in_pairs = protocol == 3 && count.is_some();
    let popped = change(key, held, |set| {
        set.pop(wanted as usize, reversed, in_pairs, protocol, replies)
    })?;
    match popped {
        Ok(Some(removed)) => drop(removed?),
        Ok(None) => replies.extend(b"*0\r\n"),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn change<T>(
    key: &[u8],
    held: &mut Locks,
    change: impl FnOnce(&mut SortedSet) -> T,
) -> Option<Outcome<Option<T>>> {
    change_group(key, None, held, |group| match group {
        Group::SortedSet(set) => Ok((change(set), 0)),
        _ => Err(WRONG_TYPE),
    })
}

fn take(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    take: impl FnOnce(&mut SortedSet) -> Vec<Key>,
) -> Option<()> {
    match change(key, held, take)?.map(Option::unwrap_or_default) {
        Ok(removed) => replies.extend(format!(":{}\r\n", removed.len()).into_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn count_between(
    key: &[u8],
    limits: Outcome<Limits>,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match limits {
        Ok(limits) => read(key, held, replies, |set, replies| {
            let range = set.between(&limits, false, NO_LIMIT);
            write!(replies, ":{}\r\n", range.len()).ok()
        })?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn count(key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    read(key, held, replies, |set, replies| {
        replies.extend(format!(":{}\r\n", set.len()).into_bytes());
        Some(())
    })
}

pub fn score(
    key: &[u8],
    name: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    read(key, held, replies, |set, replies| {
        reply_score(set.score(name), protocol, replies)
    })
}

pub fn scores(
    key: &[u8],
    names: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    read(key, held, replies, |set, replies| {
        write!(replies, "*{}\r\n", names.len()).ok()?;
        let mut scores = names.iter().map(|name| set.score(name));
        scores.try_for_each(|score| reply_score(score, protocol, replies))
    })
}

pub fn rank(
    command: &[u8],
    key: &[u8],
    name: &[u8],
    option: Option<&Key>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if option.is_some_and(|option| !option.eq_ignore_ascii_case(b"WITHSCORE")) {
        replies.extend(SYNTAX_ERROR.as_bytes());
        return Some(());
    }
    read(key, held, replies, |set, replies| {
        let Some(mut rank) = set.rank(name) else {
            if option.is_some() && protocol == 2 {
                replies.extend(b"*-1\r\n");
            } else {
                missing(protocol, replies);
            }
            return Some(());
        };
        if command == b"ZREVRANK" {
            rank = set.len() - 1 - rank;
        }
        if option.is_some() {
            write!(replies, "*2\r\n:{rank}\r\n").ok()?;
            return reply_score(set.score(name), protocol, replies);
        }
        write!(replies, ":{rank}\r\n").ok()
    })
}

pub fn range(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match read_selection(name, &request[2..], protocol) {
        Ok(selection) => read(&request[1], held, replies, |set, replies| {
            if selection.needs_key && set.len() == 0 {
                replies.extend(blocking::nothing(protocol).as_bytes());
                return Some(());
            }
            set.write(set.select(&selection), &selection, protocol, replies)
        })?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn store(
    target: &mut Key,
    source: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let selection = match read_selection(b"ZRANGESTORE", words, 2) {
        Ok(selection) => selection,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    lock_all([&**target, source].into_iter(), held)?;
    let mut copy = None;
    read(source, held, replies, |set, _| {
        copy = Some(set.copy(set.select(&selection))?);
        Some(())
    })?;
    let Some(set) = copy else {
        return Some(());
    };
    put(mem::take(target), set, held, replies)
}

pub fn put(target: Key, set: SortedSet, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let count = set.len();
    let hash = hash_key(&target);
    let mut table = lock_shard(hash, held)?;
    let replaced = if count == 0 {
        table.remove_replaced(hash, &target)
    } else {
        let value = Value::Group(Box::new(Group::SortedSet(set)));
        table.insert(hash, target, value, NEVER)
    };
    drop(table);
    held.let_go();
    drop(replaced);
    write!(replies, ":{count}\r\n").ok()
}

pub fn read(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&SortedSet, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(|item| item.value().group()) {
        Some(Ok(Group::SortedSet(set))) => read(set, replies),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(&SortedSet::default(), replies),
    }
}

fn read_pairs<'a>(
    name: &[u8],
    words: &'a mut [Key],
) -> Outcome<(AddOptions, Vec<f64>, &'a mut [Key])> {
    let mut options = AddOptions::default();
    let mut start = 0;
    if name == b"ZINCRBY" {
        options.incr = true;
    } else {
        start = read_add_options(words, &mut options)?;
    }
    let pairs = &mut words[start..];
    let scores = pairs.iter().step_by(2).map(|score| read_score(score));
    let scores = scores.collect::<Option<_>>().ok_or(NOT_A_FLOAT)?;
    Ok((options, scores, pairs))
}

fn read_add_options(words: &[Key], options: &mut AddOptions) -> Outcome<usize> {
    let mut start = 0;
    for word in words {
        let option = match word.to_ascii_uppercase().as_slice() {
            b"NX" => &mut options.nx,
            b"XX" => &mut options.xx,
            b"GT" => &mut options.gt,
            b"LT" => &mut options.lt,
            b"CH" => &mut options.ch,
            b"INCR" => &mut options.incr,
            _ => break,
        };
        *option = true;
        start += 1;
    }
    let length = words.len() - start;
    if length == 0 || length % 2 == 1 {
        return Err(SYNTAX_ERROR);
    }
    if options.nx && options.xx {
        return Err(NX_AND_XX);
    }
    if [options.nx, options.gt, options.lt]
        .map(usize::from)
        .iter()
        .sum::<usize>()
        > 1
    {
        return Err(GT_LT_NX);
    }
    if options.incr && length > 2 {
        return Err(ONE_PAIR);
    }
    Ok(start)
}

fn read_selection<'a>(name: &[u8], words: &'a [Key], protocol: i64) -> Outcome<Selection<'a>> {
    let takes_all = name == b"ZRANGE" || name == b"ZRANGESTORE";
    let mut by = match name {
        b"ZRANGEBYSCORE" | b"ZREVRANGEBYSCORE" => By::Score,
        b"ZRANGEBYLEX" | b"ZREVRANGEBYLEX" => By::Name,
        _ => By::Position,
    };
    let mut reversed = name.starts_with(b"ZREVRANGE");
    let mut with_scores = false;
    let mut needs_key = false;
    let mut limit = (0, -1);
    let mut rest = &words[2..];
    while let [word, after @ ..] = rest {
        rest = after;
        match (word.to_ascii_uppercase().as_slice(), after) {
            (b"WITHSCORES", _) if name != b"ZRANGESTORE" => with_scores = true,
            (b"XX", _) if name != b"ZRANGESTORE" => needs_key = true,
            (b"REV", _) if takes_all && !reversed => reversed = true,
            (b"BYSCORE", _) if takes_all && by == By::Position => by = By::Score,
            (b"BYLEX", _) if takes_all && by == By::Position => by = By::Name,
            (b"LIMIT", [skipped, count, after @ ..]) => {
                limit = read_positions(skipped, count).ok_or(NOT_A_NUMBER)?;
                rest = after;
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    let least = &words[usize::from(reversed)];
    let most = &words[usize::from(!reversed)];
    let wanted = match by {
        By::Position if limit.1 != -1 => return Err(LIMIT_ALONE),
        By::Position => {
            Wanted::Positions(read_positions(&words[0], &words[1]).ok_or(NOT_A_NUMBER)?)
        }
        By::Score => Wanted::Between(read_limits(least, most)?, limit),
        By::Name if with_scores => return Err(SCORES_BY_NAME),
        By::Name => Wanted::Between(read_names(least, most)?, limit),
    };
    Ok(Selection {
        wanted,
        reversed,
        with_scores,
        in_pairs: with_scores && protocol == 3,
        needs_key,
    })
}

fn read_limits<'a>(least: &[u8], most: &[u8]) -> Outcome<Limits<'a>> {
    let limits = read_limit(least).zip(read_limit(most));
    limits.ok_or(NOT_A_LIMIT)
}

pub fn skip_spaces(text: &[u8]) -> &[u8] {
    let is_space = |byte: &u8| byte.is_ascii_whitespace() || *byte == 11;
    let start = text.iter().position(|byte| !is_space(byte));
    &text[start.unwrap_or(text.len())..]
}

fn read_limit<'a>(text: &[u8]) -> Option<Limit<'a>> {
    let score = text.strip_prefix(b"(");
    let is_open = score.is_some();
    let score = skip_spaces(score.unwrap_or(text));
    Some(Limit::Score(read_float(score)?, is_open))
}

fn read_names<'a>(least: &'a [u8], most: &'a [u8]) -> Outcome<Limits<'a>> {
    let limits = read_name(least).zip(read_name(most));
    limits.ok_or(NOT_A_NAME)
}

fn read_name(text: &[u8]) -> Option<Limit<'_>> {
    match text {
        b"-" => Some(Limit::Start),
        b"+" => Some(Limit::End),
        [b'[', name @ ..] => Some(Limit::Name(name, false)),
        [b'(', name @ ..] => Some(Limit::Name(name, true)),
        _ => None,
    }
}

pub fn read_score(text: &[u8]) -> Option<f64> {
    let score = read_float(text)?;
    let digits = text.split(|byte| b"eEpP".contains(byte)).next()?;
    let too_large = score.is_infinite() && digits.iter().any(u8::is_ascii_digit);
    let is_more = |byte: &u8| byte.is_ascii_hexdigit() && *byte != b'0';
    let too_small = score == 0.0 && digits.iter().any(is_more);
    (!too_large && !too_small).then_some(score)
}

pub fn read_float(text: &[u8]) -> Option<f64> {
    let text = str::from_utf8(text).ok()?;
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let digits = digits.strip_prefix("0x").or(digits.strip_prefix("0X"));
    let Some(digits) = digits else {
        return text.parse().ok().filter(|number: &f64| !number.is_nan());
    };
    let (digits, exponent) = digits.split_once(['p', 'P']).unwrap_or((digits, "0"));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let digits = [whole, part].concat();
    let number = u128::from_str_radix(&digits, 16).ok()? as f64;
    let exponent = exponent.parse::<i32>().ok()?;
    let number = number * 2f64.powi(exponent.saturating_sub(part.len() as i32 * 4));
    let number = [number, -number][usize::from(text.starts_with('-'))];
    (!digits.starts_with('+')).then_some(number)
}

pub fn reply_score(score: Option<f64>, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let Some(score) = score else {
        missing(protocol, replies);
        return Some(());
    };
    with_text(score, |text| write_score(text, protocol, replies))
}

pub fn with_text<T>(score: f64, show: impl FnOnce(&str) -> T) -> T {
    let whole = score as i64;
    let is_whole = (whole as f64).to_bits() == score.to_bits();
    if is_whole && whole.unsigned_abs() <= LARGEST_WHOLE {
        show(whole.format_into(&mut NumBuffer::new()))
    } else {
        show(&show_score(score))
    }
}

pub fn write_score(text: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    if protocol == 3 {
        return write!(replies, ",{text}\r\n").ok();
    }
    bulk(text.as_bytes(), replies)
}

fn show_score(score: f64) -> String {
    if (1e-3..1e4).contains(&score.abs()) {
        return score.to_string();
    }
    let text = format!("{score:e}");
    let Some((digits, exponent)) = text.split_once('e') else {
        return text;
    };
    let power = exponent.parse::<i32>().unwrap_or(0);
    let length = digits.bytes().filter(u8::is_ascii_digit).count() as i32;
    if (-6..8).contains(&(power + 1 - length)) {
        return score.to_string();
    }
    format!("{digits}e{power:+}")
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"ZPOPMIN" | b"ZPOPMAX", [_, _, _, _, ..]) => replies.extend(SYNTAX_ERROR.as_bytes()),
        (b"ZADD", [_, key, words @ ..]) if words.len() > 1 => {
            add(name, key, words, protocol, held, replies)?
        }
        (b"ZINCRBY", [_, key, pair @ ..]) if pair.len() == 2 => {
            add(name, key, pair, protocol, held, replies)?
        }
        (b"ZREM", [_, key, names @ ..]) if !names.is_empty() => remove(key, names, held, replies)?,
        (b"ZCARD", [_, key]) => count(key, held, replies)?,
        (b"ZSCORE", [_, key, member]) => score(key, member, protocol, held, replies)?,
        (b"ZRANK" | b"ZREVRANK", [_, key, member, option @ ..]) if option.len() < 2 => {
            rank(name, key, member, option.first(), protocol, held, replies)?
        }
        (b"ZMSCORE", [_, key, names @ ..]) if !names.is_empty() => {
            scores(key, names, protocol, held, replies)?
        }
        (b"ZPOPMIN" | b"ZPOPMAX", [_, key, count @ ..]) => {
            pop(name, key, count.first(), protocol, held, replies)?
        }
        (b"ZREMRANGEBYRANK", [_, key, first, last]) => {
            remove_positions(key, first, last, held, replies)?
        }
        (
            b"ZRANGE" | b"ZRANGEBYSCORE" | b"ZRANGEBYLEX" | b"ZREVRANGE" | b"ZREVRANGEBYSCORE"
            | b"ZREVRANGEBYLEX",
            [_, _, _, _, ..],
        ) => range(name, request, protocol, held, replies)?,
        (b"ZRANGESTORE", [_, target, source, words @ ..]) if words.len() > 1 => {
            store(target, source, words, held, replies)?
        }
        (b"ZCOUNT", [_, key, least, most]) => {
            count_between(key, read_limits(least, most), held, replies)?
        }
        (b"ZLEXCOUNT", [_, key, least, most]) => {
            count_between(key, read_names(least, most), held, replies)?
        }
        (b"ZREMRANGEBYSCORE", [_, key, least, most]) => {
            remove_between(key, read_limits(least, most), held, replies)?
        }
        (b"ZREMRANGEBYLEX", [_, key, least, most]) => {
            remove_between(key, read_names(least, most), held, replies)?
        }
        (b"ZSCAN", [_, key, cursor, options @ ..]) => {
            scan::fields(name, key, cursor, options, held, replies)?
        }
        _ => sorted_set_algebra::run(name, request, protocol, held, replies)?,
    }
    Some(())
}
