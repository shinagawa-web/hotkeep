use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};
use std::iter;
use std::mem;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use crate::cluster::new_id;
use crate::random;
use crate::slots::SLOTS;

const START: [u8; 4] = *b"HKC4";
const PONG: u8 = 0;
const PING: u8 = 1;
const MEET: u8 = 2;
const UPDATE: u8 = 3;
const ASK_VOTE: u8 = 4;
const ASK_VOTE_BY_HAND: u8 = 5;
const VOTE: u8 = 6;
pub const HOLD: u8 = 7;
const READY: u8 = 8;
const LET_GO: u8 = 9;
pub const PUBLISHED: usize = 4;
pub const PUBLISHED_IN_SHARD: usize = 10;
const TYPES: [usize; 10] = [1, 0, 2, 7, 5, 5, 6, 8, 0, 0];
const LEAST_GOSSIP: usize = 3;
const LONGEST_SILENCE: u64 = 1000;
const MOST_SUSPECTED: usize = 100;
const MEETING_TIME: u64 = 1000;
const PROOF_TIME: u64 = 3000;
const FORGET_TIME: u64 = 60_000;
const AWAY_TIME: u64 = 3_600_000;
const TELL_TIME: u64 = 1000;
const LEFT_TIME: u64 = 2000;
const RELEASE_TIME: u64 = 1000;
const TAKEN_TIME: u64 = 10_000;
const GIVEN_TIME: u64 = 10_000;
const ASK_AGAIN_PAUSE: u64 = 100;
const ELECTION_PAUSE: u64 = 500;
const RANK_PAUSE: u64 = 1000;
const ALONE_TIME: u64 = 5000;
const LEAST_TO_LEAVE: usize = 2;
const NAME_PART: usize = 20;
const NAME_LEFT_OUT: u8 = 255;
const SEEN_START: [u8; 8] = *b"HOTKSEEN";
const SEEN_V6_START: [u8; 4] = *b"HKV6";
/// Is added to the length of the name.
const STAYS_REPLICA: u8 = 128;
const NO_SLOTS: [u8; SLOTS / 8] = [0; SLOTS / 8];
const EPOCH_WITH_OTHERS: &str = "-ERR The user can assign a config epoch only when the node \
    does not know any other node.\r\n";
const EPOCH_IS_SET: &str = "-ERR Node config epoch is already non-zero\r\n";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id(pub [u8; 20]);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub address: IpAddr,
    pub port: u16,
    pub bus_port: u16,
}

#[derive(Clone, Copy, Default)]
pub struct Seen {
    pub port: u16,
    pub v4: Option<Ipv4Addr>,
    pub v6: Option<Ipv6Addr>,
    pub priority: u32,
}

pub struct Node {
    pub id: Id,
    pub place: Place,
    pub seen: Seen,
    pub primary: Option<Id>,
    pub shard: Id,
    pub offset: u64,
    epoch: u64,
    voted: u64,
    pub suspected: bool,
    pub failed: bool,
    heard: u64,
    pinged: u64,
    answered: u64,
    unproven_until: Option<u64>,
    reports: BTreeMap<Id, u64>,
    pub name: String,
    reads_names: bool,
    /// Whether it never takes over from its primary by itself.
    pub stays_replica: bool,
    had_replicas: bool,
    alone_since: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct Open {
    pub other: Id,
    pub is_taken: bool,
}

#[derive(Clone, Copy)]
struct Taken {
    source: Id,
    until: u64,
    asked: u64,
}

struct Given {
    until: u64,
    epoch: u64,
    asked: u64,
}

struct Meeting {
    id: Id,
    until: u64,
    is_asked: bool,
}

struct Gossip {
    id: Id,
    place: Place,
    down: bool,
}

pub struct Message {
    pub kind: u8,
    pub from: Id,
    pub place: Place,
    primary: Option<Id>,
    shard: Id,
    offset: u64,
    last_vote: u64,
    epoch: u64,
    current_epoch: u64,
    slots: Vec<u8>,
    open: BTreeMap<u16, Open>,
    gossip: Vec<Gossip>,
    forgotten: Vec<Id>,
    name: Option<String>,
    reads_names: bool,
    stays_replica: bool,
    seen: Seen,
}

pub struct Letter {
    pub place: Place,
    pub bytes: Vec<u8>,
}

struct Slots {
    bits: Vec<u8>,
    count: usize,
    confirmed: u64,
}

#[derive(Default)]
struct Election {
    start: u64,
    epoch: u64,
    votes: BTreeSet<Id>,
}

type Ranges = BTreeMap<Id, Vec<(usize, usize)>>;

pub struct Cluster {
    pub me: Id,
    /// Where this server listens, whatever it announces.
    pub own: Place,
    pub offset: u64,
    last_vote: u64,
    election: Election,
    by_hand_from: u64,
    by_hand_until: u64,
    goal: u64,
    held: BTreeMap<Id, u64>,
    pub nodes: BTreeMap<Id, Node>,
    pub owners: Vec<Option<Id>>,
    ranges: OnceLock<Ranges>,
    slots: BTreeMap<Id, Slots>,
    pub open: BTreeMap<u16, Open>,
    claimed: Vec<u64>,
    unclaimed: Vec<u8>,
    taken: BTreeMap<u16, Taken>,
    dropped: BTreeMap<u16, Taken>,
    copied: BTreeSet<u16>,
    pub foreign: BTreeSet<u16>,
    given: BTreeMap<usize, Given>,
    epoch: u64,
    pub timeout: u64,
    pub by_hand_time: u64,
    pub is_old: bool,
    pub needs_all_slots: bool,
    pub joins_takers: bool,
    pub barrier: usize,
    taker: Option<Id>,
    meeting: BTreeMap<Place, Meeting>,
    forgotten: BTreeMap<Id, u64>,
    told_to_forget: BTreeMap<Id, u64>,
    away: BTreeMap<Id, u64>,
    left: BTreeMap<Id, u64>,
    turn: usize,
    started: u64,
    ticked: u64,
}

impl Letter {
    pub fn find_type(&self) -> usize {
        find_type(self.bytes[START.len()])
    }
}

impl Node {
    fn count_reports(&self, primaries: &BTreeSet<Id>, now: u64, timeout: u64) -> usize {
        let oldest = now.saturating_sub(2 * timeout);
        let reports = self.reports.iter();
        let reports = reports.filter(|(id, time)| primaries.contains(id) && **time > oldest);
        reports.count()
    }
}

impl Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut parts = self.0.as_chunks().0.iter();
        parts.try_for_each(|part| write!(f, "{:08x}", u32::from_be_bytes(*part)))
    }
}

impl Seen {
    fn write(&self, bytes: &mut Vec<u8>) {
        bytes.extend(SEEN_START);
        bytes.extend(self.port.to_be_bytes());
        bytes.extend(self.v4.unwrap_or(Ipv4Addr::UNSPECIFIED).octets());
        bytes.extend(self.priority.to_be_bytes());
        bytes.extend([0; 2]);
        bytes.extend(SEEN_V6_START);
        bytes.extend(self.v6.unwrap_or(Ipv6Addr::UNSPECIFIED).octets());
    }

    fn read(&mut self, part: &Id) {
        let mut rest = &part.0[..];
        if let Some(mut rest) = rest.strip_prefix(&SEEN_START) {
            self.port = take(&mut rest).map_or(0, u16::from_be_bytes);
            let address = take::<4>(&mut rest).map(Ipv4Addr::from);
            self.v4 = address.filter(|address| !address.is_unspecified());
            self.priority = take(&mut rest).map_or(0, u32::from_be_bytes);
        } else if take(&mut rest) == Some(SEEN_V6_START) {
            let address = take::<16>(&mut rest).map(Ipv6Addr::from);
            self.v6 = address.filter(|address| !address.is_unspecified());
        }
    }
}

impl Place {
    pub fn seen_as(self, seen: Seen, is_v6: bool) -> Place {
        let addresses = [seen.v4.map(IpAddr::from), seen.v6.map(IpAddr::from)];
        Place {
            address: addresses[usize::from(is_v6)].unwrap_or(self.address),
            port: [seen.port, self.port][usize::from(seen.port == 0)],
            ..self
        }
    }

    fn is_at(&self, other: &Place) -> bool {
        (self.address, self.port) == (other.address, other.port)
    }

    pub fn show_address(&self) -> String {
        let mut shown = [self.address.to_string(), String::new()];
        mem::take(&mut shown[usize::from(self.address.is_unspecified())])
    }

    fn write(&self, bytes: &mut Vec<u8>) {
        let address = match self.address {
            IpAddr::V4(address) => address.to_ipv6_mapped(),
            IpAddr::V6(address) => address,
        };
        bytes.extend(address.octets());
        bytes.extend(self.port.to_be_bytes());
        bytes.extend(self.bus_port.to_be_bytes());
    }

    fn read(rest: &mut &[u8]) -> Option<Place> {
        Some(Place {
            address: Ipv6Addr::from(take::<16>(rest)?).to_canonical(),
            port: u16::from_be_bytes(take(rest)?),
            bus_port: u16::from_be_bytes(take(rest)?),
        })
    }
}

fn take<const LENGTH: usize>(rest: &mut &[u8]) -> Option<[u8; LENGTH]> {
    let (part, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(*part)
}

impl Message {
    pub fn new(me: Id, shard: Id, place: Place) -> Message {
        Message {
            kind: PONG,
            from: me,
            place,
            primary: None,
            shard,
            offset: 0,
            last_vote: 0,
            epoch: 0,
            current_epoch: 0,
            slots: vec![0; SLOTS / 8],
            open: BTreeMap::new(),
            gossip: Vec::new(),
            forgotten: Vec::new(),
            name: None,
            reads_names: false,
            stays_replica: false,
            seen: Seen::default(),
        }
    }

    fn is_after(&self, owner: &Node, slot: usize) -> bool {
        let open = self.open.get(&(slot as u16));
        let is_taken = open.is_some_and(|open| open.is_taken & (open.other == owner.id));
        (self.epoch, is_taken) > (owner.epoch, false)
    }

    pub fn write(&self) -> Vec<u8> {
        let mut bytes = START.to_vec();
        bytes.push(self.kind);
        bytes.extend(self.from.0);
        self.place.write(&mut bytes);
        bytes.push(self.primary.is_some().into());
        bytes.extend(self.primary.unwrap_or(self.from).0);
        bytes.extend(self.shard.0);
        bytes.extend(self.offset.to_be_bytes());
        bytes.extend(self.last_vote.to_be_bytes());
        bytes.extend(self.epoch.to_be_bytes());
        bytes.extend(self.current_epoch.to_be_bytes());
        bytes.extend(&self.slots);
        bytes.extend((self.open.len() as u16).to_be_bytes());
        for (slot, open) in &self.open {
            bytes.extend(slot.to_be_bytes());
            bytes.extend(open.other.0);
            bytes.push(open.is_taken.into());
        }
        bytes.extend((self.gossip.len() as u32).to_be_bytes());
        for told in &self.gossip {
            bytes.extend(told.id.0);
            told.place.write(&mut bytes);
            bytes.push(told.down.into());
        }
        bytes
    }

    pub fn read(rest: &mut &[u8]) -> Option<Message> {
        (take(rest)? == START).then_some(())?;
        let mut message = Message {
            kind: take::<1>(rest)?[0],
            from: Id(take(rest)?),
            place: Place::read(rest)?,
            primary: Some(take::<1>(rest)? != [0])
                .zip(Some(Id(take(rest)?)))
                .and_then(|(is_replica, primary)| is_replica.then_some(primary)),
            shard: Id(take(rest)?),
            offset: u64::from_be_bytes(take(rest)?),
            last_vote: u64::from_be_bytes(take(rest)?),
            epoch: u64::from_be_bytes(take(rest)?),
            current_epoch: u64::from_be_bytes(take(rest)?),
            slots: take::<{ SLOTS / 8 }>(rest)?.to_vec(),
            open: BTreeMap::new(),
            gossip: Vec::new(),
            forgotten: Vec::new(),
            name: None,
            reads_names: false,
            stays_replica: false,
            seen: Seen::default(),
        };
        for _ in 0..u16::from_be_bytes(take(rest)?) {
            let slot = u16::from_be_bytes(take(rest)?);
            let open = Open {
                other: Id(take(rest)?),
                is_taken: take::<1>(rest)? != [0],
            };
            message.open.insert(slot, open);
        }
        for _ in 0..u32::from_be_bytes(take(rest)?) {
            message.gossip.push(Gossip {
                id: Id(take(rest)?),
                place: Place::read(rest)?,
                down: take::<1>(rest)? != [0],
            });
        }
        Some(message)
    }

    pub fn read_letter(mut rest: &[u8]) -> Option<Message> {
        let mut message = Message::read(&mut rest)?;
        message.reads_names = rest.len() % NAME_PART == 1;
        if message.reads_names {
            (rest, message.name, message.stays_replica) = split_name(rest)?;
        }
        message.forgotten = iter::from_fn(|| take(&mut rest).map(Id)).collect();
        let ids = message.forgotten.iter();
        ids.for_each(|id| message.seen.read(id));
        Some(message)
    }
}

pub fn find_type(kind: u8) -> usize {
    TYPES.get(usize::from(kind)).copied().unwrap_or_default()
}

fn split_name(bytes: &[u8]) -> Option<(&[u8], Option<String>, bool)> {
    let (parts, rest) = bytes.split_last()?;
    if *parts == NAME_LEFT_OUT {
        return Some((rest, None, false));
    }
    let stays_replica = parts & STAYS_REPLICA > 0;
    let parts = parts & !STAYS_REPLICA;
    let start = rest.len().checked_sub(usize::from(parts) * NAME_PART)?;
    let (rest, name) = rest.split_at(start);
    let name = String::from_utf8_lossy(name);
    let name = name.trim_end_matches('\0').into();
    Some((rest, Some(name), stays_replica))
}

fn write_name(name: &str, stays_replica: bool, bytes: &mut Vec<u8>) {
    let parts = name.len().div_ceil(NAME_PART);
    bytes.extend(name.as_bytes());
    bytes.resize(bytes.len() + parts * NAME_PART - name.len(), 0);
    bytes.push(parts as u8 | [0, STAYS_REPLICA][usize::from(stays_replica)]);
}

fn find_ranges(owners: &[Option<Id>]) -> Ranges {
    let mut found = Ranges::new();
    let mut first = 0;
    for owned in owners.chunk_by(|slot, next| slot == next) {
        let next = first + owned.len();
        if let Some(id) = owned[0] {
            found.entry(id).or_default().push((first, next - 1));
        }
        first = next;
    }
    found
}

fn has(slots: &[u8], slot: usize) -> bool {
    slots[slot / 8] >> (slot % 8) & 1 == 1
}

fn share_slots(first: &[u8], second: &[u8]) -> bool {
    let (first, second) = (first.as_chunks().0, second.as_chunks().0);
    let mut pairs = first.iter().zip(second);
    pairs.any(|(one, other)| u128::from_ne_bytes(*one) & u128::from_ne_bytes(*other) != 0)
}

impl Cluster {
    pub fn load(
        mut bytes: &[u8],
        timeout: u64,
        needs_all_slots: bool,
        joins_takers: bool,
        now: u64,
    ) -> Option<Cluster> {
        let own = Message::read(&mut { bytes })?;
        let me = own.from;
        let mut cluster = Cluster {
            me,
            own: own.place,
            offset: 0,
            last_vote: own.last_vote,
            election: Election::default(),
            by_hand_time: 0,
            is_old: false,
            by_hand_from: 0,
            by_hand_until: 0,
            goal: 0,
            held: BTreeMap::new(),
            nodes: BTreeMap::new(),
            owners: vec![None; SLOTS],
            ranges: OnceLock::new(),
            slots: BTreeMap::new(),
            open: BTreeMap::new(),
            claimed: vec![0; SLOTS],
            unclaimed: NO_SLOTS.to_vec(),
            taken: BTreeMap::new(),
            dropped: BTreeMap::new(),
            copied: BTreeSet::new(),
            foreign: BTreeSet::new(),
            given: BTreeMap::new(),
            epoch: 0,
            timeout,
            needs_all_slots,
            joins_takers,
            barrier: 1,
            taker: None,
            meeting: BTreeMap::new(),
            forgotten: BTreeMap::new(),
            told_to_forget: BTreeMap::new(),
            away: BTreeMap::new(),
            left: BTreeMap::new(),
            turn: 0,
            started: now,
            ticked: now,
        };
        while !bytes.is_empty() {
            let message = Message::read(&mut bytes)?;
            cluster.learn(&message, now);
        }
        cluster.keep_taken(&own.open, now);
        cluster.open = own.open;
        cluster.close_slots();
        for node in cluster.nodes.values_mut().filter(|node| node.id != me) {
            node.heard = 0;
            node.answered = 0;
            node.suspected = true;
        }
        Some(cluster)
    }

    pub fn my_primary(&self) -> Option<&Node> {
        self.nodes.get(&self.nodes.get(&self.me)?.primary?)
    }

    pub fn followed_place(&self) -> Option<Place> {
        let met = || self.met_primary().map(|(place, _)| *place);
        self.my_primary().map(|primary| primary.place).or_else(met)
    }

    fn met_primary(&self) -> Option<(&Place, &Meeting)> {
        let primary = self.nodes.get(&self.me)?.primary?;
        let mut meeting = self.meeting.iter();
        meeting.find(|(_, meeting)| meeting.id == primary)
    }

    pub fn is_replica(&self) -> bool {
        let me = self.nodes.get(&self.me);
        me.is_some_and(|me| me.primary.is_some())
    }

    fn stays_replica(&self) -> bool {
        let me = self.nodes.get(&self.me);
        me.is_some_and(|me| me.stays_replica)
    }

    pub fn find_met(&self, name: &[u8]) -> Option<Id> {
        let mut ids = self.meeting.values().map(|meeting| meeting.id);
        ids.find(|id| id.to_string().as_bytes() == name)
    }

    pub fn known_places(&self) -> impl Iterator<Item = (Id, Place)> {
        let nodes = self.nodes.values().map(|node| (node.id, node.place));
        let meeting = self.asked_meetings();
        nodes.chain(meeting.map(|(place, meeting)| (meeting.id, *place)))
    }

    pub fn find_place(&self, id: Id) -> Option<Place> {
        let mut known = self.known_places();
        known.find_map(|(known, place)| (known == id).then_some(place))
    }

    pub fn find_seen(&self, id: Id) -> Seen {
        self.nodes
            .get(&id)
            .map_or_else(Seen::default, |node| node.seen)
    }

    pub fn name_of(&self, id: Id) -> &str {
        self.nodes.get(&id).map_or("", |node| &node.name)
    }

    pub fn is_primary(&self, id: Id) -> bool {
        let node = self.nodes.get(&id);
        node.is_none_or(|node| node.primary.is_none())
    }

    pub fn followed_shard(&self) -> Option<Id> {
        self.my_primary().map(|primary| primary.shard)
    }

    pub fn replicas_of(&self, id: Id) -> impl Iterator<Item = &Node> {
        let nodes = self.nodes.values();
        nodes.filter(move |node| node.primary == Some(id))
    }

    pub fn shards(&self) -> BTreeMap<Id, Vec<&Node>> {
        let mut shards = BTreeMap::<_, Vec<_>>::new();
        let nodes = self.nodes.values();
        for node in nodes.filter(|node| node.unproven_until.is_none()) {
            shards.entry(node.shard).or_default().push(node);
        }
        for nodes in shards.values_mut() {
            nodes.sort_by_key(|node| node.primary.is_some());
        }
        shards
    }

    pub fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn follow(&mut self, id: Id) -> Option<()> {
        let shard = self.nodes.get(&id)?.shard;
        self.follow_as(id, shard)
    }

    pub fn follow_met(&mut self, id: Id) -> Option<()> {
        let shard = self.nodes.get(&self.me)?.shard;
        self.follow_as(id, shard)
    }

    fn follow_as(&mut self, id: Id, shard: Id) -> Option<()> {
        let me = self.nodes.get_mut(&self.me)?;
        (me.primary, me.shard) = (Some(id), shard);
        self.open.clear();
        self.given.clear();
        self.dropped.clear();
        self.copied.clear();
        self.foreign.clear();
        self.held.clear();
        self.taker = None;
        self.by_hand_until = 0;
        self.election = Election::default();
        Some(())
    }

    pub fn leave_primary(&mut self, shard: Id) -> Option<()> {
        let me = self.nodes.get_mut(&self.me)?;
        me.primary.take()?;
        me.shard = shard;
        self.open.clear();
        self.by_hand_until = 0;
        self.election = Election::default();
        Some(())
    }

    fn note_open(&mut self, message: &Message) {
        let primary = self.my_primary().map(|primary| primary.id);
        if primary == Some(message.from) && message.kind != UPDATE {
            self.open = message.open.clone();
        }
        let next = message.primary.filter(|next| *next != self.me);
        let next = next.unwrap_or(message.from);
        let open = self.open.values_mut();
        open.filter(|open| open.other == message.from)
            .for_each(|open| open.other = next);
    }

    pub fn has_taker(&self) -> bool {
        self.taker.is_some()
    }

    pub fn join_taker(&mut self, counts: &[usize]) -> Option<()> {
        let taker = self.nodes.get(&self.taker?)?;
        let next = taker.primary.unwrap_or(taker.id);
        let me = self.nodes.get(&self.me)?;
        let is_free = !self.has_slots(me.primary.unwrap_or(self.me)) & (next != self.me);
        let mut slots = self.owners.iter().zip(counts).enumerate();
        let keeps_keys = slots.any(|(slot, (owner, count))| {
            let is_only_here = owner.is_none() | self.open.contains_key(&(slot as u16));
            is_only_here & (*count > 0)
        });
        (is_free & !keeps_keys).then_some(())?;
        self.follow(next)
    }

    pub fn is_silent(&self, node: &Node, now: u64) -> bool {
        node.suspected && now > node.heard.max(self.started) + self.timeout
    }

    pub fn ask_by_hand(&mut self, goes_alone: bool, now: u64) {
        self.by_hand_from = now;
        self.by_hand_until = now + self.by_hand_time;
        self.goal = [u64::MAX, 0][usize::from(goes_alone)];
        self.election = Election::default();
    }

    pub fn take_over(&mut self, epoch: u64, now: u64) -> Option<()> {
        let me = self.nodes.get_mut(&self.me)?;
        let primary = me.primary.take();
        me.epoch = epoch;
        self.epoch = self.epoch.max(epoch);
        for slot in self.slots_of(primary?).collect::<Vec<_>>() {
            self.set_owner(slot, Some(self.me));
            self.claimed[slot] = now;
        }
        self.note_copied();
        self.by_hand_until = 0;
        self.election = Election::default();
        Some(())
    }

    fn note_copied(&mut self) {
        let slots = 0..SLOTS as u16;
        let owners = &self.owners;
        let is_foreign = |slot: &u16| owners[usize::from(*slot)] != Some(self.me);
        let copied = slots.filter(|slot| is_foreign(slot) & !self.open.contains_key(slot));
        self.copied = copied.collect();
    }

    fn note_foreign(&mut self, from: Id, told: &[u8]) {
        let (owners, open) = (&self.owners, &self.open);
        let is_told = |slot: &u16| {
            let is_open = open.contains_key(slot);
            let slot = usize::from(*slot);
            has(told, slot) & (owners[slot] == Some(from)) & !is_open
        };
        self.foreign.extend(self.copied.extract_if(.., is_told));
    }

    pub fn take_over_alone(&mut self, now: u64) -> Option<()> {
        let top = self.nodes.values().map(|node| node.epoch).max()?;
        self.take_over(top.max(self.epoch).saturating_add(1), now)
    }

    pub fn tell_ready(&mut self, id: Id) -> Option<Vec<Letter>> {
        let place = self.nodes.get(&id)?.place;
        let wanted = self.is_holding().then_some((place, READY));
        Some(self.letters(wanted.into_iter().collect()))
    }

    pub fn save(&self) -> Vec<u8> {
        let others = self.nodes.values().filter(|node| node.id != self.me);
        let nodes = self.nodes.get(&self.me).into_iter().chain(others);
        let messages = nodes.flat_map(|node| self.messages_to_save(node));
        messages.collect::<Vec<_>>().concat()
    }

    fn messages_to_save(&self, node: &Node) -> [Vec<u8>; 2] {
        let mut message = self.message(node, PONG);
        let claimed = message.write();
        message.slots = self.bits(node.id).to_vec();
        let is_claimed = self.claims_of(node.id) == message.slots;
        [
            [message.write(), Vec::new()][usize::from(is_claimed)].clone(),
            claimed,
        ]
    }

    pub fn slots_of(&self, id: Id) -> impl Iterator<Item = usize> + '_ {
        (0..SLOTS).filter(move |slot| self.owners[*slot] == Some(id))
    }

    pub fn ranges_of(&self, id: Id) -> &[(usize, usize)] {
        let ranges = self.ranges.get_or_init(|| find_ranges(&self.owners));
        ranges.get(&id).map_or(&[], Vec::as_slice)
    }

    pub fn has_slots(&self, id: Id) -> bool {
        self.slots.contains_key(&id)
    }

    fn bits(&self, id: Id) -> &[u8] {
        self.slots.get(&id).map_or(&NO_SLOTS, |slots| &slots.bits)
    }

    fn claims_of(&self, id: Id) -> Vec<u8> {
        let owned = self.bits(id).iter().zip(&self.unclaimed);
        owned.map(|(owned, unclaimed)| owned & !unclaimed).collect()
    }

    fn waits_for_a_claim(&self) -> bool {
        let mut given = self.given.keys();
        given.any(|slot| has(&self.unclaimed, *slot))
    }

    fn set_owner(&mut self, slot: usize, owner: Option<Id>) {
        self.ranges.take();
        self.unclaimed[slot / 8] &= !(1 << (slot % 8));
        self.taken.remove(&(slot as u16));
        self.dropped.remove(&(slot as u16));
        self.given.remove(&slot);
        let before = mem::replace(&mut self.owners[slot], owner);
        let bit = 1 << (slot % 8);
        if let Some(slots) = before.and_then(|id| self.slots.get_mut(&id)) {
            slots.bits[slot / 8] ^= bit;
            slots.count -= 1;
        }
        if let Some(id) = owner {
            let slots = self.slots.entry(id).or_insert_with(|| Slots {
                bits: NO_SLOTS.to_vec(),
                count: 0,
                confirmed: 0,
            });
            slots.bits[slot / 8] ^= bit;
            slots.count += 1;
        }
        before
            .filter(|id| self.slots[id].count == 0)
            .and_then(|id| self.slots.remove(&id));
    }

    fn primaries(&self) -> BTreeSet<Id> {
        let owners = self.slots.keys().copied();
        owners.filter(|id| self.nodes.contains_key(id)).collect()
    }

    fn show_open(&self) -> BTreeMap<u16, Open> {
        let taken = self.taken.iter().map(|(slot, taken)| {
            let (other, is_taken) = (taken.source, true);
            (*slot, Open { other, is_taken })
        });
        taken.chain(self.open.clone()).collect()
    }

    fn message(&self, node: &Node, kind: u8) -> Message {
        let source = node.primary.and_then(|id| self.nodes.get(&id));
        let source = source.unwrap_or(node);
        Message {
            kind,
            primary: node.primary,
            last_vote: self.last_vote,
            epoch: source.epoch,
            current_epoch: self.epoch,
            slots: self.claims_of(source.id),
            open: [BTreeMap::new(), self.show_open()][usize::from(node.id == self.me)].clone(),
            ..Message::new(node.id, node.shard, node.place)
        }
    }

    fn letter(&mut self, place: Place, kind: u8) -> Option<Letter> {
        let mut message = self.message(self.nodes.get(&self.me)?, kind);
        message.offset = self.offset;
        let count = self.nodes.len();
        let shown = LEAST_GOSSIP.max(count / 10);
        let turn = self.turn % count;
        let nodes = self.nodes.values().enumerate();
        let nodes = nodes.filter(|(_, node)| node.id != self.me && node.unproven_until.is_none());
        let (suspected, living): (Vec<_>, Vec<_>) = nodes.partition(|(_, node)| node.suspected);
        let first = random() % suspected.len().max(1);
        let most = suspected.len().min(MOST_SUSPECTED);
        let suspected = suspected.iter().cycle().skip(first).take(most);
        let living = living.iter();
        let living = living.filter(|(at, _)| (at + count - turn) % count < shown);
        message.gossip = suspected
            .chain(living)
            .map(|(_, node)| Gossip {
                id: node.id,
                place: node.place,
                down: node.suspected,
            })
            .collect();
        self.turn += 1;
        let mut bytes = message.write();
        bytes.extend(self.told_to_forget.keys().flat_map(|id| id.0));
        let me = self.nodes.get(&self.me);
        me.map_or_else(Seen::default, |me| me.seen)
            .write(&mut bytes);
        let mut nodes = self.nodes.values();
        if nodes.any(|node| node.reads_names && node.place.is_at(&place)) {
            let stays_replica = self.stays_replica();
            write_name(self.name_of(self.me), stays_replica, &mut bytes);
        } else {
            bytes.push(NAME_LEFT_OUT);
        }
        Some(Letter { place, bytes })
    }

    pub fn others(&self) -> Vec<Place> {
        let others = self.nodes.values().filter(|node| node.id != self.me);
        others.map(|node| node.place).collect()
    }

    pub fn others_of_shard(&self) -> Vec<Place> {
        let mine = self.my_primary().map_or(self.me, |primary| primary.id);
        let nodes = self.nodes.values().filter(|node| node.id != self.me);
        let mates = nodes.filter(|node| node.id == mine || node.primary == Some(mine));
        mates.map(|node| node.place).collect()
    }

    pub fn tell_all(&mut self) -> Vec<Letter> {
        self.send_all(PONG)
    }

    fn send_all(&mut self, kind: u8) -> Vec<Letter> {
        let others = self.others().into_iter();
        self.letters(others.zip(iter::repeat(kind)).collect())
    }

    fn letters(&mut self, wanted: Vec<(Place, u8)>) -> Vec<Letter> {
        let wanted = wanted.into_iter();
        wanted
            .filter_map(|(place, kind)| self.letter(place, kind))
            .collect()
    }

    pub fn meet(&mut self, place: Place, is_asked: bool, now: u64) {
        let until = now + self.timeout.max(MEETING_TIME);
        let meeting = || Meeting {
            id: new_id(),
            until,
            is_asked,
        };
        let meeting = self.meeting.entry(place).or_insert_with(meeting);
        meeting.is_asked |= is_asked;
    }

    pub fn set_epoch(&mut self, epoch: u64) -> Result<(), &'static str> {
        let is_alone = self.nodes.len() == 1;
        is_alone.then_some(()).ok_or(EPOCH_WITH_OTHERS)?;
        for node in self.nodes.values_mut() {
            (node.epoch == 0).then_some(()).ok_or(EPOCH_IS_SET)?;
            node.epoch = epoch;
        }
        self.epoch = self.epoch.max(epoch);
        Ok(())
    }

    pub fn raise_epoch(&mut self) -> Option<(bool, u64)> {
        let top = self.nodes.values().map(|node| node.epoch).max()?;
        let top = top.max(self.epoch);
        let nodes = self.nodes.values();
        let nodes = nodes.filter(|node| (node.epoch, node.primary) == (top, None));
        let count = nodes.count();
        let me = self.nodes.get_mut(&self.me)?;
        let is_raised = me.epoch != top || count > 1 || top == 0;
        self.epoch = top.saturating_add(is_raised.into());
        me.epoch = self.epoch;
        Some((is_raised, me.epoch))
    }

    pub fn give(&mut self, slot: usize, id: Id, now: u64) {
        self.claimed[slot] = now;
        let before = self.owners[slot];
        let was_mine = before == Some(self.me);
        self.set_owner(slot, Some(id));
        let is_last = was_mine & self.joins_takers & !self.has_slots(self.me);
        self.taker = [self.taker, Some(id)][usize::from(is_last)];
        let open = self.open.remove(&(slot as u16));
        if was_mine & (id != self.me) {
            self.epoch = self.epoch.saturating_add(1);
            let given = Given {
                until: now + GIVEN_TIME,
                epoch: self.epoch,
                asked: u64::MAX,
            };
            self.given.insert(slot, given);
        }
        let source = open.map(|open| open.other).or(before);
        if let Some(source) = source.filter(|_| (id == self.me) & !was_mine) {
            self.note_taken(slot as u16, source, now);
            self.raise_epoch();
        }
    }

    fn note_taken(&mut self, slot: u16, source: Id, now: u64) {
        let (until, asked) = (now + TAKEN_TIME, u64::MAX);
        let taken = Taken {
            source,
            until,
            asked,
        };
        self.taken.insert(slot, taken);
    }

    pub fn forget_taken(&mut self, slots: &[usize]) {
        self.taken
            .retain(|slot, _| !slots.contains(&usize::from(*slot)));
    }

    fn keep_taken(&mut self, open: &BTreeMap<u16, Open>, now: u64) {
        for (slot, open) in open {
            if open.is_taken & (self.owners.get(usize::from(*slot)) == Some(&Some(self.me))) {
                self.note_taken(*slot, open.other, now);
            }
        }
    }

    fn end_import(&mut self, slot: usize, message: &Message) {
        let nodes = &self.nodes;
        let ended = self.open.extract_if(slot as u16..=slot as u16, |_, open| {
            let source = nodes.get(&open.other);
            let is_other = source.is_some_and(|source| source.shard != message.shard);
            let is_newer = source.is_some_and(|source| message.is_after(source, slot));
            open.is_taken & is_other & is_newer
        });
        ended.for_each(drop);
    }

    fn close_slots(&mut self) {
        let owner = self.my_primary().map_or(self.me, |primary| primary.id);
        let owners = &self.owners;
        self.open.retain(|slot, open| {
            let is_mine = owners.get(usize::from(*slot)) == Some(&Some(owner));
            is_mine != open.is_taken
        });
    }

    pub fn delete_slots(&mut self, slots: impl Iterator<Item = usize>) {
        for slot in slots {
            let taken = self.taken.remove_entry(&(slot as u16));
            self.set_owner(slot, None);
            self.dropped.extend(taken);
        }
        self.close_slots();
    }

    pub fn has_forgotten(&self, name: &[u8], now: u64) -> bool {
        let mut forgotten = self.forgotten.iter();
        forgotten.any(|(id, until)| *until > now && id.to_string().as_bytes() == name)
    }

    pub fn forget_everywhere(&mut self, id: Id, now: u64) {
        self.forget(id, now);
        let until = now + TELL_TIME.max(self.timeout / 2);
        self.told_to_forget.insert(id, until);
    }

    fn forget_told(&mut self, ids: &[Id], now: u64) {
        let primary = self.my_primary().map(|primary| primary.id);
        let kept = [Some(self.me), primary];
        for id in ids.iter().filter(|id| !kept.contains(&Some(**id))) {
            self.away.remove(id);
            if self.nodes.contains_key(id) {
                self.forget(*id, now);
            }
        }
    }

    fn forget(&mut self, id: Id, now: u64) {
        self.remove(id);
        self.forgotten.insert(id, now + FORGET_TIME);
    }

    fn remove(&mut self, id: Id) {
        self.delete_slots(self.slots_of(id).collect::<Vec<_>>().into_iter());
        self.nodes.remove(&id);
        self.meeting.retain(|_, meeting| meeting.id != id);
        self.open.retain(|_, open| open.other != id);
    }

    fn end_meetings(&mut self, now: u64) {
        let meeting = self.meeting.values();
        let late = meeting.filter(|meeting| meeting.until < now);
        let ids: Vec<_> = late.map(|meeting| meeting.id).collect();
        ids.into_iter().for_each(|id| self.remove(id));
    }

    fn name_met(&mut self, met: Id, id: Id) {
        for slot in self.slots_of(met).collect::<Vec<_>>() {
            self.set_owner(slot, Some(id));
        }
        let open = self.open.values_mut();
        open.filter(|open| open.other == met)
            .for_each(|open| open.other = id);
    }

    fn remove_unproven(&mut self, now: u64) {
        let primary = self.my_primary().map(|primary| primary.id);
        let nodes = self.nodes.values();
        let late = nodes.filter(|node| node.unproven_until.is_some_and(|until| until < now));
        let ids = late.map(|node| node.id);
        let ids: Vec<_> = ids.filter(|id| Some(*id) != primary).collect();
        for id in ids {
            self.remove(id);
            self.away.insert(id, now + AWAY_TIME);
        }
    }

    pub fn reset(&mut self, new: Option<Id>, shard: Id, now: u64) -> Option<()> {
        let mut me = self.nodes.remove(&self.me)?;
        let others = self.nodes.keys();
        self.left.extend(others.map(|id| (*id, now + LEFT_TIME)));
        let keeps = u64::from(new.is_none());
        me.id = new.unwrap_or(self.me);
        me.primary = None;
        me.shard = shard;
        me.epoch *= keeps;
        self.epoch *= keeps;
        self.me = me.id;
        self.nodes = BTreeMap::from([(me.id, me)]);
        self.owners = vec![None; SLOTS];
        self.ranges.take();
        self.slots.clear();
        self.unclaimed.fill(0);
        self.open.clear();
        self.taken.clear();
        self.dropped.clear();
        self.given.clear();
        self.taker = None;
        self.by_hand_until = 0;
        self.held.clear();
        self.meeting.clear();
        self.forgotten.clear();
        self.told_to_forget.clear();
        self.away.clear();
        Some(())
    }

    fn comes_back(&self, slot: usize, message: &Message, now: u64) -> bool {
        let given = self.given.get(&slot);
        given.is_some_and(|given| {
            let is_answer = message.current_epoch >= given.asked;
            is_answer & (message.kind != UPDATE) & (now < given.until)
        })
    }

    fn ask_new_owner(&mut self, message: &Message) -> Option<(Place, u8)> {
        let next = self.epoch.saturating_add(1);
        let owners = &self.owners;
        let given = self.given.iter_mut().filter(|(slot, given)| {
            let is_missing = !has(&message.slots, **slot) & (owners[**slot] == Some(message.from));
            let is_first = (given.asked == u64::MAX) & (message.kind != UPDATE);
            is_missing & is_first & (message.current_epoch >= given.epoch)
        });
        let asked = given.map(|(_, given)| given.asked = next).count();
        self.epoch = [self.epoch, next][usize::from(asked > 0)];
        (asked > 0).then_some((message.place, PING))
    }

    fn ask_takers(&mut self, asking: &BTreeMap<u16, Taken>) {
        let next = self.epoch.saturating_add(1);
        for slot in asking.keys() {
            let taken = self.taken.get_mut(slot);
            let asked = taken.map_or(0, |taken| {
                taken.asked = taken.asked.min(next);
                taken.asked
            });
            self.epoch = self.epoch.max(asked);
        }
    }

    fn learn(&mut self, message: &Message, now: u64) -> Option<()> {
        let from = message.from;
        let is_direct = message.kind != UPDATE;
        let unproven_until = now + self.timeout.max(PROOF_TIME);
        let node = self.nodes.entry(from).or_insert_with(|| Node {
            id: from,
            place: message.place,
            seen: Seen::default(),
            primary: None,
            shard: message.shard,
            offset: 0,
            epoch: 0,
            voted: 0,
            suspected: false,
            failed: false,
            heard: 0,
            pinged: 0,
            answered: now * u64::from(is_direct),
            unproven_until: Some(unproven_until),
            reports: BTreeMap::new(),
            name: String::new(),
            reads_names: false,
            stays_replica: false,
            had_replicas: false,
            alone_since: None,
        });
        (is_direct | (message.epoch > node.epoch)).then_some(())?;
        let is_same_role = node.primary == message.primary;
        let known = [0, node.epoch][usize::from(is_same_role)];
        node.epoch = message.epoch.max(known);
        node.primary = message.primary;
        node.shard = message.shard;
        if is_direct {
            node.place = message.place;
            node.seen = message.seen;
            node.reads_names = message.reads_names;
            if message.name.is_some() {
                node.stays_replica = message.stays_replica;
            }
            let none = (!message.reads_names).then(String::new);
            let name = message.name.clone().or(none);
            node.name = name.unwrap_or(mem::take(&mut node.name));
            node.offset = message.offset;
            node.heard = now;
            node.suspected = false;
            node.failed = false;
        }
        if message.kind == PONG {
            node.answered = node.answered.max(node.pinged);
            node.unproven_until = None;
        }
        let me = self.nodes.get(&self.me)?;
        let followed = me.primary.unwrap_or(self.me);
        let next = message.primary.filter(|next| *next != self.me);
        let next = next.filter(|_| followed == from);
        let (mut lost, mut back) = (0, 0);
        self.epoch = self.epoch.max(message.current_epoch).max(message.epoch);
        let told = [&message.slots, &NO_SLOTS[..]][usize::from(message.primary.is_some())];
        let is_same = !self.waits_for_a_claim() && self.claims_of(from) == told;
        let is_old = me.epoch <= message.epoch;
        let is_related = me.shard == message.shard;
        let is_newer = message.epoch > me.epoch;
        let is_later = |slot: &u16, taken: &Taken| {
            let open = message.open.get(slot);
            let from_me = open.is_some_and(|open| open.is_taken & (open.other == self.me));
            from_me & ((taken.source != from) | is_newer)
        };
        let mut taken = self.taken.clone();
        taken.retain(|slot, taken| {
            let is_answer = is_later(slot, taken) & (message.current_epoch >= taken.asked);
            let is_kept = !is_related & !is_answer;
            is_kept & is_old & has(told, usize::from(*slot)) & (now < taken.until)
        });
        let asking = taken.clone().into_iter();
        let asking: BTreeMap<_, _> = asking
            .filter(|(slot, taken)| is_later(slot, taken))
            .collect();
        let is_older = message.epoch < me.epoch;
        self.dropped.retain(|slot, dropped| {
            let is_kept = is_older & has(told, usize::from(*slot)) & (now < dropped.until);
            (dropped.source != from) | is_kept
        });
        self.ask_takers(&asking);
        let confirmed = self.slots.get_mut(&from).map_or(0, |slots| {
            slots.confirmed = [slots.confirmed, now][usize::from(is_same)];
            slots.confirmed
        });
        for slot in 0..SLOTS * usize::from(!is_same) {
            let dropped = self.dropped.get(&(slot as u16));
            let is_refused = dropped.is_some_and(|dropped| dropped.source == from);
            let is_free = has(&self.unclaimed, slot);
            let has = has(told, slot) && !taken.contains_key(&(slot as u16)) && !is_refused;
            let owner = self.owners[slot];
            let before = || self.nodes.get(&owner?);
            let is_newer = || before().is_none_or(|node| message.is_after(node, slot));
            let is_kept = owner == Some(from);
            let is_released = now > self.claimed[slot].max(confirmed) + RELEASE_TIME;
            let is_gone = is_released & !self::has(&message.slots, slot);
            let is_back = is_gone & self.comes_back(slot, message, now);
            if has && (is_kept || is_free || is_newer()) {
                lost += usize::from(owner == Some(followed));
                let is_mine = owner == Some(self.me);
                self.foreign.extend(is_mine.then_some(slot as u16));
                self.set_owner(slot, Some(from));
                self.end_import(slot, message);
                self.claimed[slot] = now;
            } else if is_kept && is_back {
                back += 1;
                self.set_owner(slot, Some(self.me));
            } else if is_kept {
                self.unclaimed[slot / 8] |= 1 << (slot % 8);
            }
        }
        if is_direct {
            self.note_foreign(from, told);
        }
        let is_raised = usize::from(is_direct & ((taken.len() > asking.len()) | (back > 0)));
        self.epoch = self.epoch.saturating_add(is_raised as u64);
        let me = self.nodes.get_mut(&self.me)?;
        me.epoch = [me.epoch, self.epoch][is_raised];
        let is_replaced = is_related && lost > 0;
        let has_slots = self.has_slots(followed);
        let is_taker = self.joins_takers && lost > 0;
        let taker = [self.taker, Some(from)][usize::from(is_taker)];
        self.taker = [taker, None][usize::from(has_slots)];
        let next = next.or(is_replaced.then_some(from));
        let next = next.filter(|_| !has_slots);
        next.map_or(Some(()), |next| self.follow(next))
    }

    fn find_newer(&self, message: &Message) -> Vec<Id> {
        let nodes = self.nodes.values();
        let newer = nodes.filter(|node| node.epoch > message.epoch);
        let ids = newer.map(|node| node.id);
        ids.filter(|id| share_slots(&self.claims_of(*id), &message.slots))
            .collect()
    }

    fn vote(&mut self, message: &Message, now: u64) -> Option<()> {
        let epoch = message.current_epoch;
        let has_vote = self.has_slots(self.me);
        let is_newest = self.find_newer(message).is_empty() & (epoch == self.epoch);
        let primary = self.nodes.get_mut(&message.primary?)?;
        let is_by_hand = message.kind == ASK_VOTE_BY_HAND;
        let is_allowed = primary.failed | is_by_hand;
        let has_waited = is_by_hand | (now > primary.voted + 2 * self.timeout);
        let votes = has_vote & is_newest & is_allowed & has_waited & (epoch > self.last_vote);
        votes.then_some(())?;
        primary.voted = now;
        self.last_vote = epoch;
        Some(())
    }

    fn count_vote(&mut self, message: &Message, now: u64) -> Option<()> {
        let voters = self.primaries();
        let epoch = self.election.epoch;
        let is_late = (self.by_hand_until > 0) & (now >= self.by_hand_until);
        let is_counted = (epoch > 0) & (message.last_vote == epoch) & !is_late;
        (is_counted & voters.contains(&message.from)).then_some(())?;
        self.election.votes.insert(message.from);
        self.election.votes.retain(|id| voters.contains(id));
        let is_elected = self.election.votes.len() > voters.len() / 2;
        is_elected.then_some(())?;
        self.take_over(epoch, now)
    }

    fn give_up(&mut self, now: u64) -> Option<(Place, u8)> {
        let is_over = self.by_hand_until > 0 && now >= self.by_hand_until;
        let place = self.my_primary().filter(|_| is_over)?.place;
        self.by_hand_until = 0;
        self.election = Election::default();
        Some((place, LET_GO))
    }

    fn find_patience(&self, is_by_hand: bool) -> u64 {
        let spent = self.election.start.saturating_sub(self.by_hand_from);
        let by_hand = ASK_AGAIN_PAUSE + u64::from(self.me.0[0]) + spent / 2;
        let longest = 2 * self.timeout;
        [longest, by_hand.min(longest)][usize::from(is_by_hand)]
    }

    pub fn ask(&mut self, now: u64) -> Vec<Letter> {
        let wanted = self.ask_votes(now).unwrap_or_default();
        self.letters(wanted)
    }

    fn ask_votes(&mut self, now: u64) -> Option<Vec<(Place, u8)>> {
        let primary = self.my_primary()?;
        let (id, place, failed) = (primary.id, primary.place, primary.failed);
        let is_by_hand = now < self.by_hand_until;
        if is_by_hand && self.goal == u64::MAX {
            return Some(vec![(place, HOLD)]);
        }
        let is_ready = is_by_hand & (self.offset >= self.goal);
        let is_due = is_ready | (failed & !self.is_old & !self.stays_replica());
        let is_wanted = is_due & (self.offset > 0) & self.has_slots(id);
        let mut epochs = self.nodes.values().map(|node| node.epoch);
        let is_lost = is_ready & epochs.any(|epoch| epoch >= self.election.epoch);
        if !is_wanted || is_lost || now > self.election.start + self.find_patience(is_ready) {
            self.election = Election::default();
        }
        is_wanted.then_some(())?;
        if self.election.start == 0 {
            let priority = self.find_seen(self.me).priority;
            let mine = (self.offset, Reverse(priority), self.me);
            let better = self.replicas_of(id).filter(|node| !node.stays_replica);
            let places = better.map(|node| (node.offset, Reverse(node.seen.priority), node.id));
            let rank = places.filter(|place| *place > mine).count() as u64;
            let pause = ELECTION_PAUSE + u64::from(self.me.0[0]) + rank * RANK_PAUSE;
            self.election.start = now + pause * u64::from(!is_ready);
        }
        (self.election.epoch == 0 && now >= self.election.start).then_some(())?;
        self.epoch = self.epoch.saturating_add(1);
        self.election.epoch = self.epoch;
        let kind = [ASK_VOTE, ASK_VOTE_BY_HAND][usize::from(is_ready)];
        Some(self.others().into_iter().zip(iter::repeat(kind)).collect())
    }

    /// Another server knows the one it meets by the place it asked. If that is not the announced
    /// one, it is told there first.
    fn answer_where_asked(&mut self, place: Place, here: IpAddr) -> Option<Letter> {
        let asked = Place {
            address: here,
            ..self.own
        };
        let announced = mem::replace(&mut self.nodes.get_mut(&self.me)?.place, asked);
        let is_other = !asked.is_at(&announced);
        let letter = is_other.then(|| self.letter(place, PONG)).flatten();
        self.nodes.get_mut(&self.me)?.place = announced;
        letter
    }

    fn answer_left(&mut self, message: &Message) -> Option<Vec<Letter>> {
        let is_answered = message.kind == PING && self.left.contains_key(&message.from);
        is_answered.then(|| self.letters(vec![(message.place, PONG)]))
    }

    fn note_replaced(&mut self, message: &Message) -> Option<Vec<Letter>> {
        let mut nodes = self.nodes.values_mut();
        let is_lost = |node: &&mut Node| !node.suspected && node.place.is_at(&message.place);
        let node = nodes.find(is_lost).filter(|_| message.kind == PONG)?;
        node.heard = 0;
        node.suspected = true;
        Some(self.tell_all())
    }

    pub fn receive(
        &mut self,
        mut message: Message,
        [here, there]: [IpAddr; 2],
        now: u64,
    ) -> Option<Vec<Letter>> {
        let from = message.from;
        (from != self.me).then_some(())?;
        if message.place.address.is_unspecified() {
            message.place.address = there;
        }
        let place = message.place;
        let met = self.met_primary().map(|(place, _)| *place);
        let is_followed = met.is_some_and(|met| met.is_at(&place));
        let is_answer = message.kind != PING || self.nodes.contains_key(&from);
        let meeting = self
            .meeting
            .extract_if(.., |met, _| is_answer && met.is_at(&place));
        let ended: Vec<_> = meeting.map(|(_, meeting)| meeting.id).collect();
        let has_left = self.left.get(&from) > Some(&now);
        let is_back = message.kind == PING && self.away.contains_key(&from);
        let is_met = !ended.is_empty() || message.kind == MEET && !has_left || is_back;
        if !is_met && !self.nodes.contains_key(&from) {
            return self
                .answer_left(&message)
                .or_else(|| self.note_replaced(&message));
        }
        ended.into_iter().for_each(|met| self.name_met(met, from));
        let newer = self.find_newer(&message);
        let newer = newer.iter().filter(|_| message.kind != UPDATE);
        let newer = newer.filter_map(|id| self.nodes.get(id));
        let updates = newer.map(|node| self.message(node, UPDATE).write());
        let updates = updates.map(|bytes| Letter { place, bytes });
        let mut letters: Vec<_> = updates.collect();
        let followed = self.my_primary().map(|primary| primary.id);
        self.learn(&message, now);
        let question = self.ask_new_owner(&message);
        letters.extend(self.letters(question.into_iter().collect()));
        is_followed.then(|| self.follow(from));
        self.note_open(&message);
        self.close_slots();
        if is_met {
            self.away.remove(&from);
            self.forgotten.remove(&from);
            self.told_to_forget.remove(&from);
        }
        self.forget_told(&message.forgotten, now);

        let me = self.nodes.get_mut(&self.me)?;
        if me.place.address.is_unspecified() {
            me.place.address = here;
        }
        let is_replica = me.primary.or(message.primary).is_some();
        let is_shared = (me.epoch, self.me < from, is_replica) == (message.epoch, true, false);
        let is_shared = is_shared & self.held.is_empty();
        self.epoch = self.epoch.saturating_add(is_shared.into());
        me.epoch = [me.epoch, self.epoch][usize::from(is_shared)];

        let sender = self.nodes.get(&from);
        let is_proven = sender.is_some_and(|sender| sender.unproven_until.is_none());
        for told in &message.gossip {
            if let Some(node) = self.nodes.get_mut(&told.id) {
                node.reports.insert(from, now * u64::from(told.down));
                node.unproven_until = [node.unproven_until, None][usize::from(is_proven)];
            } else if !told.down && self.forgotten.get(&told.id) < Some(&now) {
                self.meet(told.place, false, now);
            }
        }
        let is_mine = message.primary == Some(self.me);
        let is_followed = self.my_primary().is_some_and(|primary| primary.id == from);
        match message.kind {
            MEET => {
                letters.extend(self.answer_where_asked(place, here));
                letters.extend(self.letter(place, PONG));
            }
            PING => letters.extend(self.letter(place, PONG)),
            ASK_VOTE | ASK_VOTE_BY_HAND => {
                let vote = self.vote(&message, now);
                letters.extend(vote.and_then(|()| self.letter(place, VOTE)));
            }
            VOTE => {
                self.count_vote(&message, now);
            }
            HOLD if is_mine => {
                self.held.insert(from, now + self.by_hand_time);
            }
            LET_GO => {
                self.held.remove(&from);
            }
            PONG | READY => {
                let is_ready = message.kind == READY;
                self.goal = [self.goal, message.offset][usize::from(is_followed & is_ready)];
                let asks = is_ready | (self.election.epoch > 0);
                letters.extend(asks.then(|| self.ask(now)).into_iter().flatten());
            }
            _ => {}
        }
        if self.my_primary().map(|primary| primary.id) != followed {
            letters.extend(self.tell_all());
        }
        Some(letters)
    }

    fn find_next_to_ping(&self, now: u64) -> Option<Id> {
        let nodes = self.nodes.values().filter(|node| node.id != self.me);
        let last = nodes.clone().map(|node| node.pinged).max()?;
        let answered = nodes.filter(|node| node.answered >= node.pinged);
        let next = answered.min_by_key(|node| node.pinged)?;
        (now >= last + LONGEST_SILENCE).then_some(next.id)
    }

    fn list_living_replicas(&self) -> BTreeMap<Id, Vec<Id>> {
        let mut living = BTreeMap::<_, Vec<_>>::new();
        for node in self.nodes.values().filter(|node| !node.suspected) {
            if let Some(primary) = node.primary {
                living.entry(primary).or_default().push(node.id);
            }
        }
        living
    }

    fn note_alone(&mut self, living: &BTreeMap<Id, Vec<Id>>, now: u64) {
        for node in self.nodes.values_mut() {
            let has_some = living.contains_key(&node.id);
            node.had_replicas |= has_some | node.primary.is_some();
            let is_alone = node.had_replicas & !has_some & !node.suspected;
            let since = node.alone_since.unwrap_or(now);
            node.alone_since = (is_alone & node.primary.is_none()).then_some(since);
        }
    }

    fn find_alone(&self, living: &BTreeMap<Id, Vec<Id>>, now: u64) -> Option<Id> {
        let primary = self.my_primary().filter(|primary| !primary.suspected)?;
        let mates = living.get(&primary.id)?;
        let most = living.values().map(Vec::len).max()?;
        let is_enough = mates.len() >= most.max(LEAST_TO_LEAVE).max(self.barrier + 1);
        let moves = is_enough & self.joins_takers & (mates.first() == Some(&self.me));
        let is_alone = |node: &&Node| {
            let is_late = node
                .alone_since
                .is_some_and(|since| now > since + ALONE_TIME);
            is_late & self.has_slots(node.id)
        };
        let alone = self.nodes.values().find(is_alone);
        alone.filter(|_| moves).map(|node| node.id)
    }

    pub fn tick(&mut self, now: u64) -> Vec<Letter> {
        self.end_meetings(now);
        self.held.retain(|_, until| now < *until);
        self.told_to_forget.retain(|_, until| now < *until);
        self.away.retain(|_, until| now < *until);
        let meeting = self.meeting.keys().map(|place| (*place, MEET));
        let mut wanted = meeting.collect::<Vec<_>>();
        let primaries = self.primaries();
        let next = self.find_next_to_ping(now);
        let late = now.saturating_sub(self.ticked + self.timeout / 4);
        self.ticked = now;
        self.remove_unproven(now.saturating_sub(late));
        for node in self.nodes.values_mut().filter(|node| node.id != self.me) {
            node.heard = (node.heard + late).min(now);
            node.unproven_until = node.unproven_until.map(|until| until + late);
            node.suspected = now > node.heard + self.timeout;
            let own = usize::from(primaries.contains(&self.me));
            let reports = node.count_reports(&primaries, now, self.timeout);
            let is_known = own + reports > primaries.len() / 2;
            node.failed = node.suspected & is_known;
            if now >= node.pinged + self.timeout / 4 || next == Some(node.id) {
                node.pinged = now;
                wanted.push((node.place, PING));
            }
        }
        let living = self.list_living_replicas();
        self.note_alone(&living, now);
        let alone = self.find_alone(&living, now);
        let joined = alone.and_then(|id| self.follow(id));
        let told = joined.map(|()| self.others()).unwrap_or_default();
        wanted.extend(told.into_iter().zip(iter::repeat(PONG)));
        wanted.extend(self.give_up(now));
        wanted.extend(self.ask_votes(now).unwrap_or_default());
        self.letters(wanted)
    }

    pub fn count_reports(&self, id: Id, now: u64) -> usize {
        let node = self.nodes.get(&id);
        node.map_or(0, |node| {
            node.count_reports(&self.primaries(), now, self.timeout)
        })
    }

    pub fn contact_until(&self) -> u64 {
        let primaries = self.primaries();
        let nodes = primaries.iter().filter_map(|id| self.nodes.get(id));
        let times = nodes.map(|node| [node.answered, u64::MAX][usize::from(node.id == self.me)]);
        let mut times: Vec<_> = times.collect();
        times.sort_by(|a, b| b.cmp(a));
        let last = times.get(primaries.len() / 2).unwrap_or(&0);
        last.saturating_add(self.timeout)
    }

    pub fn is_ok(&self) -> bool {
        let primaries = self.primaries();
        let mut nodes = primaries.iter().filter_map(|id| self.nodes.get(id));
        let count: usize = self.slots.values().map(|slots| slots.count).sum();
        let is_covered = count == SLOTS && nodes.all(|n| !n.failed);
        !self.needs_all_slots || is_covered
    }

    fn asked_meetings(&self) -> impl Iterator<Item = (&Place, &Meeting)> {
        let meeting = self.meeting.iter();
        meeting.filter(|(_, meeting)| meeting.is_asked)
    }

    fn show_ranges(&self, id: Id) -> String {
        let ranges = self.ranges_of(id).iter();
        let ranges = ranges.map(|(first, last)| {
            [format!(" {first}-{last}"), format!(" {first}")][usize::from(first == last)].clone()
        });
        ranges.collect()
    }

    pub fn show_nodes(&self, is_v6: bool, is_linked: impl Fn(&Place) -> bool) -> String {
        let nodes = self.nodes.values().map(|node| self.show(node, is_v6));
        let meeting = self.asked_meetings().map(|(place, meeting)| {
            format!(
                "{} {}:{}@{} handshake - 0 0 0 {}{}\n",
                meeting.id,
                place.address,
                place.port,
                place.bus_port,
                ["disconnected", "connected"][usize::from(is_linked(place))],
                self.show_ranges(meeting.id)
            )
        });
        nodes.chain(meeting).collect()
    }

    pub fn show(&self, node: &Node, is_v6: bool) -> String {
        let place = node.place.seen_as(node.seen, is_v6);
        let is_me = usize::from(node.id == self.me);
        let open = self.open.iter().filter(|_| node.id == self.me);
        let open = open.map(|(slot, open)| {
            let arrow = ["->-", "-<-"][usize::from(open.is_taken)];
            format!(" [{slot}{arrow}{}]", open.other)
        });
        let met = self.met_primary().map(|(_, meeting)| meeting.id);
        let is_known = |id: &Id| self.nodes.contains_key(id) || met == Some(*id);
        let primary = node.primary.filter(is_known);
        let down = usize::from(node.suspected) + usize::from(node.failed);
        let role = ["master", "slave"][usize::from(node.primary.is_some())];
        format!(
            "{} {}:{}@{}{}{} {}{}{}{} {} {} {} {} {}{}{}\n",
            node.id,
            place.show_address(),
            place.port,
            place.bus_port,
            [",", ""][usize::from(node.name.is_empty())],
            node.name,
            ["", "myself,"][is_me],
            [role, "handshake"][usize::from(node.unproven_until.is_some())],
            ["", ",fail?", ",fail"][down],
            ["", ",nofailover"][usize::from(node.stays_replica)],
            primary.map_or("-".into(), |id| id.to_string()),
            node.pinged * u64::from(node.pinged > node.heard),
            [node.heard, 0][is_me],
            node.epoch,
            ["connected", "disconnected"][usize::from(node.suspected)],
            self.show_ranges(node.id),
            open.collect::<String>()
        )
    }

    pub fn show_information(&self, is_ok: bool) -> String {
        let owners = self.slots.iter();
        let owners = owners.filter_map(|(id, slots)| Some((self.nodes.get(id)?, slots.count)));
        let count = |is_counted: fn(&Node) -> bool| -> usize {
            let counted = owners.clone().filter(|(node, _)| is_counted(node));
            counted.map(|(_, count)| count).sum()
        };
        let assigned: usize = self.slots.values().map(|slots| slots.count).sum();
        let failed = count(|node| node.failed);
        let suspected = count(|node| node.suspected) - failed;
        let voters = self.primaries();
        let count_nodes = |is_counted: fn(&Node) -> bool| {
            let counted = self.nodes.values().filter(|node| is_counted(node));
            let voting = counted.clone().filter(|node| voters.contains(&node.id));
            [counted.count(), voting.count()]
        };
        let [lost, lost_voters] = count_nodes(|node| node.failed);
        let [doubted, doubted_voters] = count_nodes(|node| node.suspected && !node.failed);
        let state = ["fail", "ok"][usize::from(is_ok)];
        let my_epoch = self.nodes.get(&self.me).map_or(0, |node| node.epoch);
        format!(
            "cluster_state:{state}\r\ncluster_slots_assigned:{assigned}\r\n\
            cluster_slots_ok:{}\r\ncluster_slots_pfail:{suspected}\r\n\
            cluster_slots_fail:{failed}\r\ncluster_nodes_pfail:{doubted}\r\n\
            cluster_nodes_fail:{lost}\r\ncluster_voting_nodes_pfail:{doubted_voters}\r\n\
            cluster_voting_nodes_fail:{lost_voters}\r\ncluster_known_nodes:{}\r\n\
            cluster_size:{}\r\ncluster_current_epoch:{}\r\ncluster_my_epoch:{my_epoch}\r\n",
            assigned - suspected - failed,
            self.nodes.len() + self.asked_meetings().count(),
            voters.len(),
            self.epoch,
        )
    }
}
