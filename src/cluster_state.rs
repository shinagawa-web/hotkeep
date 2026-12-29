use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};
use std::iter;
use std::net::{IpAddr, Ipv6Addr};

use crate::slots::SLOTS;

const START: [u8; 4] = *b"HKC2";
const PONG: u8 = 0;
const PING: u8 = 1;
const MEET: u8 = 2;
const LEAST_GOSSIP: usize = 3;
const MEETING_TIME: u64 = 1000;
const FORGET_TIME: u64 = 60_000;
const RELEASE_TIME: u64 = 1000;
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

pub struct Node {
    pub id: Id,
    pub place: Place,
    epoch: u64,
    pub suspected: bool,
    pub failed: bool,
    seen: u64,
    pinged: u64,
    reports: BTreeMap<Id, u64>,
}

#[derive(Clone, Copy)]
pub struct Open {
    pub other: Id,
    pub is_taken: bool,
}

struct Gossip {
    id: Id,
    place: Place,
    down: bool,
}

pub struct Message {
    kind: u8,
    from: Id,
    place: Place,
    epoch: u64,
    current_epoch: u64,
    slots: Vec<u8>,
    open: BTreeMap<u16, Open>,
    gossip: Vec<Gossip>,
}

pub struct Letter {
    pub place: Place,
    pub bytes: Vec<u8>,
}

pub struct Cluster {
    pub me: Id,
    pub nodes: BTreeMap<Id, Node>,
    pub owners: Vec<Option<Id>>,
    pub open: BTreeMap<u16, Open>,
    claimed: Vec<u64>,
    epoch: u64,
    timeout: u64,
    needs_all_slots: bool,
    meeting: BTreeMap<Place, u64>,
    forgotten: BTreeMap<Id, u64>,
    turn: usize,
}

impl Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl Place {
    pub fn show_address(&self) -> String {
        let shown = [self.address.to_string(), String::new()];
        shown[usize::from(self.address.is_unspecified())].clone()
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
    pub fn new(me: Id, place: Place) -> Message {
        Message {
            kind: PONG,
            from: me,
            place,
            epoch: 0,
            current_epoch: 0,
            slots: vec![0; SLOTS / 8],
            open: BTreeMap::new(),
            gossip: Vec::new(),
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let mut bytes = START.to_vec();
        bytes.push(self.kind);
        bytes.extend(self.from.0);
        self.place.write(&mut bytes);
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
            epoch: u64::from_be_bytes(take(rest)?),
            current_epoch: u64::from_be_bytes(take(rest)?),
            slots: take::<{ SLOTS / 8 }>(rest)?.to_vec(),
            open: BTreeMap::new(),
            gossip: Vec::new(),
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
}

pub fn ranges(slots: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for slot in slots {
        match found.last_mut() {
            Some((_, last)) if *last + 1 == slot => *last = slot,
            _ => found.push((slot, slot)),
        }
    }
    found
}

impl Cluster {
    pub fn load(
        mut bytes: &[u8],
        timeout: u64,
        needs_all_slots: bool,
        now: u64,
    ) -> Option<Cluster> {
        let own = Message::read(&mut { bytes })?;
        let me = own.from;
        let mut cluster = Cluster {
            me,
            nodes: BTreeMap::new(),
            owners: vec![None; SLOTS],
            open: own.open,
            claimed: vec![0; SLOTS],
            epoch: 0,
            timeout,
            needs_all_slots,
            meeting: BTreeMap::new(),
            forgotten: BTreeMap::new(),
            turn: 0,
        };
        while !bytes.is_empty() {
            cluster.learn(&Message::read(&mut bytes)?, now);
        }
        Some(cluster)
    }

    pub fn save(&self) -> Vec<u8> {
        let others = self.nodes.values().filter(|node| node.id != self.me);
        let nodes = self.nodes.get(&self.me).into_iter().chain(others);
        nodes
            .flat_map(|node| self.message(node, PONG).write())
            .collect()
    }

    pub fn slots_of(&self, id: Id) -> impl Iterator<Item = usize> + '_ {
        (0..SLOTS).filter(move |slot| self.owners[*slot] == Some(id))
    }

    fn primaries(&self) -> BTreeSet<Id> {
        self.owners.iter().flatten().copied().collect()
    }

    fn message(&self, node: &Node, kind: u8) -> Message {
        let mut slots = vec![0; SLOTS / 8];
        for slot in self.slots_of(node.id) {
            slots[slot / 8] |= 1 << (slot % 8);
        }
        Message {
            kind,
            epoch: node.epoch,
            current_epoch: self.epoch,
            slots,
            open: [BTreeMap::new(), self.open.clone()][usize::from(node.id == self.me)].clone(),
            ..Message::new(node.id, node.place)
        }
    }

    fn letter(&mut self, place: Place, kind: u8) -> Option<Letter> {
        let mut message = self.message(self.nodes.get(&self.me)?, kind);
        let count = self.nodes.len();
        let shown = LEAST_GOSSIP.max(count / 10);
        let turn = self.turn % count;
        let nodes = self.nodes.values().enumerate();
        let told = nodes.filter(|(at, node)| {
            node.id != self.me && (node.suspected || (at + count - turn) % count < shown)
        });
        message.gossip = told
            .map(|(_, node)| Gossip {
                id: node.id,
                place: node.place,
                down: node.suspected,
            })
            .collect();
        self.turn += 1;
        let bytes = message.write();
        Some(Letter { place, bytes })
    }

    pub fn others(&self) -> Vec<Place> {
        let others = self.nodes.values().filter(|node| node.id != self.me);
        others.map(|node| node.place).collect()
    }

    pub fn tell_all(&mut self) -> Vec<Letter> {
        let others = self.others().into_iter();
        self.letters(others.zip(iter::repeat(PONG)).collect())
    }

    fn letters(&mut self, wanted: Vec<(Place, u8)>) -> Vec<Letter> {
        let wanted = wanted.into_iter();
        wanted
            .filter_map(|(place, kind)| self.letter(place, kind))
            .collect()
    }

    pub fn meet(&mut self, place: Place, now: u64) {
        let until = now + self.timeout.max(MEETING_TIME);
        self.meeting.entry(place).or_insert(until);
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
        let count = self.nodes.values().filter(|node| node.epoch == top).count();
        let me = self.nodes.get_mut(&self.me)?;
        let is_raised = me.epoch != top || count > 1 || top == 0;
        self.epoch = top.saturating_add(is_raised.into());
        me.epoch = self.epoch;
        Some((is_raised, me.epoch))
    }

    pub fn give(&mut self, slot: usize, id: Id, now: u64) {
        self.claimed[slot] = now;
        self.owners[slot] = Some(id);
        let open = self.open.remove(&(slot as u16));
        if id == self.me && open.is_some_and(|open| open.is_taken) {
            self.raise_epoch();
        }
    }

    fn close_slots(&mut self) {
        let (owners, me) = (&self.owners, self.me);
        self.open.retain(|slot, open| {
            let is_mine = owners.get(usize::from(*slot)) == Some(&Some(me));
            is_mine != open.is_taken
        });
    }

    pub fn delete_slots(&mut self, slots: impl Iterator<Item = usize>) {
        for slot in slots {
            self.owners[slot] = None;
        }
        self.close_slots();
    }

    pub fn forget(&mut self, id: Id, now: u64) {
        self.delete_slots(self.slots_of(id).collect::<Vec<_>>().into_iter());
        self.nodes.remove(&id);
        self.open.retain(|_, open| open.other != id);
        self.forgotten.insert(id, now + FORGET_TIME);
    }

    pub fn reset(&mut self, new: Option<Id>) -> Option<()> {
        let mut me = self.nodes.remove(&self.me)?;
        let keeps = u64::from(new.is_none());
        me.id = new.unwrap_or(self.me);
        me.epoch *= keeps;
        self.epoch *= keeps;
        self.me = me.id;
        self.nodes = BTreeMap::from([(me.id, me)]);
        self.owners = vec![None; SLOTS];
        self.open.clear();
        self.meeting.clear();
        self.forgotten.clear();
        Some(())
    }

    fn learn(&mut self, message: &Message, now: u64) {
        let from = message.from;
        let node = self.nodes.entry(from).or_insert_with(|| Node {
            id: from,
            place: message.place,
            epoch: 0,
            suspected: false,
            failed: false,
            seen: 0,
            pinged: 0,
            reports: BTreeMap::new(),
        });
        node.place = message.place;
        node.epoch = message.epoch;
        node.seen = now;
        node.suspected = false;
        node.failed = false;
        self.epoch = self.epoch.max(message.current_epoch).max(message.epoch);
        for slot in 0..SLOTS {
            let has = message.slots[slot / 8] >> (slot % 8) & 1 == 1;
            let owner = self.owners[slot];
            let before = owner.and_then(|owner| self.nodes.get(&owner));
            let is_newer = before.is_none_or(|node| node.epoch < message.epoch);
            let is_kept = owner == Some(from);
            if has && (is_kept || is_newer) {
                self.owners[slot] = Some(from);
                self.claimed[slot] = now;
            } else if is_kept && now > self.claimed[slot] + RELEASE_TIME {
                self.owners[slot] = None;
            }
        }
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
        let count = self.meeting.len();
        self.meeting
            .retain(|met, _| (met.address, met.port) != (place.address, place.port));
        let is_met = self.meeting.len() < count || message.kind == MEET;
        (is_met || self.nodes.contains_key(&from)).then_some(())?;
        self.learn(&message, now);
        self.close_slots();

        let me = self.nodes.get_mut(&self.me)?;
        if me.place.address.is_unspecified() {
            me.place.address = here;
        }
        let is_shared = (me.epoch, true) == (message.epoch, self.me < from);
        self.epoch = self.epoch.saturating_add(is_shared.into());
        me.epoch = [me.epoch, self.epoch][usize::from(is_shared)];

        for told in message.gossip {
            if let Some(node) = self.nodes.get_mut(&told.id) {
                node.reports.insert(from, now * u64::from(told.down));
            } else if !told.down && self.forgotten.get(&told.id) < Some(&now) {
                self.meet(told.place, now);
            }
        }
        let is_asked = message.kind != PONG;
        let answer = is_asked.then(|| self.letter(place, PONG));
        Some(answer.flatten().into_iter().collect())
    }

    pub fn tick(&mut self, now: u64) -> Vec<Letter> {
        self.meeting.retain(|_, until| *until >= now);
        let meeting = self.meeting.keys().map(|place| (*place, MEET));
        let mut wanted = meeting.collect::<Vec<_>>();
        let primaries = self.primaries();
        let oldest = now.saturating_sub(2 * self.timeout);
        for node in self.nodes.values_mut().filter(|node| node.id != self.me) {
            node.suspected = now > node.seen + self.timeout;
            let reports = primaries.iter().filter(|id| {
                let is_me = usize::from(**id == self.me);
                [node.reports.get(id), Some(&now)][is_me] > Some(&oldest)
            });
            let is_known = reports.count() > primaries.len() / 2;
            node.failed = node.suspected & is_known;
            if now >= node.seen.max(node.pinged) + self.timeout / 4 {
                node.pinged = now;
                wanted.push((node.place, PING));
            }
        }
        self.letters(wanted)
    }

    pub fn is_ok(&self) -> bool {
        let primaries = self.primaries();
        let nodes = primaries.iter().filter_map(|id| self.nodes.get(id));
        let seen = nodes.clone().filter(|node| !node.suspected).count();
        let is_covered =
            self.owners.iter().all(Option::is_some) && nodes.clone().all(|n| !n.failed);
        seen > primaries.len() / 2 && (!self.needs_all_slots || is_covered)
    }

    pub fn show_nodes(&self) -> String {
        self.nodes.values().map(|node| self.show(node)).collect()
    }

    fn show(&self, node: &Node) -> String {
        let is_me = usize::from(node.id == self.me);
        let slots = ranges(self.slots_of(node.id)).into_iter();
        let slots = slots.map(|(first, last)| {
            [format!(" {first}-{last}"), format!(" {first}")][usize::from(first == last)].clone()
        });
        let open = self.open.iter().filter(|_| node.id == self.me);
        let open = open.map(|(slot, open)| {
            let arrow = ["->-", "-<-"][usize::from(open.is_taken)];
            format!(" [{slot}{arrow}{}]", open.other)
        });
        let down = usize::from(node.suspected) + usize::from(node.failed);
        format!(
            "{} {}:{}@{} {}master{} - {} {} {} {}{}{}\n",
            node.id,
            node.place.show_address(),
            node.place.port,
            node.place.bus_port,
            ["", "myself,"][is_me],
            ["", ",fail?", ",fail"][down],
            node.pinged * u64::from(node.pinged > node.seen),
            [node.seen, 0][is_me],
            node.epoch,
            ["connected", "disconnected"][usize::from(node.suspected)],
            slots.collect::<String>(),
            open.collect::<String>()
        )
    }

    pub fn show_information(&self, is_ok: bool) -> String {
        let owners = self.owners.iter().flatten();
        let owners = owners.filter_map(|id| self.nodes.get(id));
        let assigned = owners.clone().count();
        let failed = owners.clone().filter(|node| node.failed).count();
        let suspected = owners.filter(|node| node.suspected).count() - failed;
        let state = ["fail", "ok"][usize::from(is_ok)];
        let my_epoch = self.nodes.get(&self.me).map_or(0, |node| node.epoch);
        format!(
            "cluster_state:{state}\r\ncluster_slots_assigned:{assigned}\r\n\
            cluster_slots_ok:{}\r\ncluster_slots_pfail:{suspected}\r\n\
            cluster_slots_fail:{failed}\r\ncluster_known_nodes:{}\r\ncluster_size:{}\r\n\
            cluster_current_epoch:{}\r\ncluster_my_epoch:{my_epoch}\r\n",
            assigned - suspected - failed,
            self.nodes.len(),
            self.primaries().len(),
            self.epoch,
        )
    }
}
