use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::iter;
use std::mem;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::{Range, RangeInclusive};
use std::path;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed,
};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::Notify;
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::{sleep, timeout};

use crate::clients::Client;
use crate::cluster_state::{
    Cluster, HOLD, Id, Letter, Message, Node, Open, PUBLISHED, PUBLISHED_IN_SHARD, Place, Seen,
    find_type,
};
use crate::commands::TAKE_NO_KEYS;
use crate::measures::{
    ANNOUNCED_BUS_PORT, ANNOUNCED_PORT, BARRIER, BY_HAND_TIME, NODE_TIMEOUT, PING_PERIOD,
    REPLICA_ORDER, SEEN_PORT, SETTINGS, VALIDITY, hold,
};
use crate::slots::{SLOTS, find_slot};
use crate::{
    Key, Locks, NOT_A_NUMBER, Outcome, SHARDS, SYNTAX_ERROR, blocking, bulk, bulks, channels,
    commands, hash_key, keys, lock_shard, migrate, missing, now, parse_number, random, replicas,
    scripts, show_text, slot_moves, slot_stats, source, write_integer,
};

pub const MESSAGE: &[u8] = b"HOTKEEPMESSAGE";

const TYPES: [&str; 11] = [
    "ping",
    "pong",
    "meet",
    "fail",
    "publish",
    "auth-req",
    "auth-ack",
    "update",
    "mfstart",
    "module",
    "publishshard",
];
const SENT: usize = 0;
const RECEIVED: usize = 1;
const DROPS_NOTHING: i64 = -1;
const DROPS_ALL: i64 = -2;
const NO_CLUSTER: &str = "-ERR Debug option only available for cluster mode enabled setup!\r\n";
const LINKS_TO_MYSELF: &str = "-ERR Cannot free cluster link(s) to myself\r\n";

pub const DISABLED: &str = "-ERR This instance has cluster support disabled\r\n";
const NOT_YET: &str = "-ERR This CLUSTER subcommand is not supported yet\r\n";
const TWO_SLOTS: &str = "-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served\r\n";
pub const DOWN: &str = "-CLUSTERDOWN The cluster is down\r\n";
pub const ONLY_READS: &str = "-CLUSTERDOWN The cluster is down and only accepts read commands\r\n";
const BAD_SLOT: &str = "-ERR Invalid slot\r\n";
const BAD_SLOT_OR_COUNT: &str = "-ERR Invalid slot or number of keys\r\n";
pub const NOT_A_SLOT: &str = "-ERR Invalid or out of range slot\r\n";
const HALF_ADDED: &str = "-ERR wrong number of arguments for 'cluster|addslotsrange' command\r\n";
const HALF_DELETED: &str = "-ERR wrong number of arguments for 'cluster|delslotsrange' command\r\n";
pub const TRY_AGAIN: &str = "-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
pub const HELD_BACK: &str = "";
const TO_MYSELF: &str = "-ERR Target node is myself\r\n";
const FORGET_MYSELF: &str = "-ERR I tried hard but I can't forget myself...\r\n";
const FORGET_PRIMARY: &str = "-ERR Can't forget my master!\r\n";
const NOT_ONE_NODE: &str = "-ERR unknown subcommand or wrong number of arguments for 'REPLICATE'. \
    Try CLUSTER HELP.\r\n";
const FOLLOW_MYSELF: &str = "-ERR Can't replicate myself\r\n";
const FOLLOW_REPLICA: &str = "-ERR I can only replicate a master, not a replica.\r\n";
const FOLLOW_WITH_DATA: &str =
    "-ERR To set a master the node must be empty and without assigned slots.\r\n";
const NOT_A_PRIMARY: &str = "-ERR The specified node is not a master\r\n";
const SLOTS_OF_REPLICA: [&str; 2] = [
    "-ERR Please use ADDSLOTS/DELSLOTS only with primaries.\r\n",
    "-ERR Please use ADDSLOTSRANGE/DELSLOTSRANGE only with primaries.\r\n",
];
const FLUSHED_BY_REPLICA: &str = "-ERR Please use FLUSHSLOTS only with primaries.\r\n";
const SET_BY_REPLICA: &str = "-ERR Please use SETSLOT only with masters.\r\n";
const TO_REPLICA: &str = "-ERR Target node is not a master\r\n";
const NOT_A_REPLICA: &str = "-ERR You should send CLUSTER FAILOVER to a replica\r\n";
const PRIMARY_IS_DOWN: &str =
    "-ERR Master is down or failed, please use CLUSTER FAILOVER FORCE\r\n";
const HAS_KEYS: &str = "-ERR CLUSTER RESET can't be called with master nodes containing keys\r\n";
const NOT_EMPTY: &str = "-ERR DB must be empty to perform CLUSTER FLUSHSLOTS.\r\n";
const EXPORTED: &str = "-ERR Slot export in progress.\r\n";
const BAD_ACTION: &str = "-ERR Invalid CLUSTER SETSLOT action or number of arguments. \
    Try CLUSTER HELP\r\n";

static HOST_NAME: Mutex<String> = Mutex::new(String::new());
static ADDRESS: Mutex<Option<IpAddr>> = Mutex::new(None);
static SEEN_V4: Mutex<String> = Mutex::new(String::new());
static SEEN_V6: Mutex<String> = Mutex::new(String::new());
static TITLE: Mutex<String> = Mutex::new(String::new());
static ENDPOINT: AtomicU8 = AtomicU8::new(0);
static STAYS_REPLICA: AtomicU8 = AtomicU8::new(0);
static IS_ON: AtomicBool = AtomicBool::new(false);
static IS_HOLDING: AtomicBool = AtomicBool::new(false);
static HOLDS_SOME: AtomicBool = AtomicBool::new(false);
static CONTACT_UNTIL: AtomicU64 = AtomicU64::new(0);
pub static NEEDS_ALL_SLOTS: Switch = Switch {
    name: "cluster-require-full-coverage",
    is_on: AtomicBool::new(true),
};
pub static CHANNELS_WHEN_DOWN: Switch = Switch {
    name: "cluster-allow-pubsubshard-when-down",
    is_on: AtomicBool::new(true),
};
pub static READS_WHEN_DOWN: Switch = Switch {
    name: "cluster-allow-reads-when-down",
    is_on: AtomicBool::new(false),
};
pub static STOPS_WRITES: Switch = Switch {
    name: "stop-writes-on-bgsave-error",
    is_on: AtomicBool::new(true),
};
pub static GATHERS_CHANGES: Switch = Switch {
    name: "repl-disable-tcp-nodelay",
    is_on: AtomicBool::new(false),
};
pub static FLUSHES_LATER: Switch = Switch {
    name: "lazyfree-lazy-user-flush",
    is_on: AtomicBool::new(true),
};
pub static DELETES_LATER: Switch = Switch {
    name: "lazyfree-lazy-user-del",
    is_on: AtomicBool::new(true),
};
pub static PROTECTS: Switch = Switch {
    name: "protected-mode",
    is_on: AtomicBool::new(true),
};
pub static SERVES_STALE: Switch = Switch {
    name: "replica-serve-stale-data",
    is_on: AtomicBool::new(true),
};
pub static IS_ANNOUNCED: Switch = Switch {
    name: "replica-announced",
    is_on: AtomicBool::new(true),
};
pub static READS_ONLY: Switch = Switch {
    name: "replica-read-only",
    is_on: AtomicBool::new(true),
};
pub static IGNORES_LIMIT: Switch = Switch {
    name: "replica-ignore-maxmemory",
    is_on: AtomicBool::new(true),
};
pub static JOINS_TAKERS: Switch = Switch {
    name: "cluster-allow-replica-migration",
    is_on: AtomicBool::new(true),
};
/// Whether requests for other servers are passed on to them.
pub static FORWARDS: Switch = Switch {
    name: "cluster-forward-requests",
    is_on: AtomicBool::new(false),
};
static OWNERS: [AtomicU8; SLOTS] = [const { AtomicU8::new(NOBODY) }; SLOTS];
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static WRITING: Mutex<()> = Mutex::new(());
pub static LINK_MEMORY: AtomicUsize = AtomicUsize::new(0);
static OVERFULL: AtomicU64 = AtomicU64::new(0);
static OPENED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static COUNTS: [[AtomicU64; TYPES.len()]; 2] =
    [const { [const { AtomicU64::new(0) }; TYPES.len()] }; 2];
static DROPPED: AtomicI64 = AtomicI64::new(DROPS_NOTHING);
static CLOSES_AT_DROPS: AtomicBool = AtomicBool::new(false);

pub const MEMORY_SETTING: &str = "cluster-link-sendbuf-limit";
const NAME_SETTING: &str = "cluster-announce-hostname";
const ADDRESS_SETTING: &str = "cluster-announce-ip";
const V4_SETTING: &str = "cluster-announce-client-ipv4";
const V6_SETTING: &str = "cluster-announce-client-ipv6";
const TITLE_SETTING: &str = "cluster-announce-human-nodename";
const FAILOVER_SETTING: &str = "cluster-replica-no-failover";
const REPLICA_SETTING: &str = "replica-announce-ip";
pub const TEXT_SETTINGS: &[&str] = &[
    NAME_SETTING,
    V4_SETTING,
    V6_SETTING,
    "cluster-preferred-endpoint-type",
    ADDRESS_SETTING,
    TITLE_SETTING,
    FAILOVER_SETTING,
    REPLICA_SETTING,
];
pub const ENDPOINTS: [&str; 3] = ["ip", "hostname", "unknown-endpoint"];
/// The last one is how hotkeep always does it: a replica without data never takes over by itself.
pub const FAILOVERS: [&str; 3] = ["no", "yes", "if-empty"];
const ALWAYS: u8 = 1;
const BY_ADDRESS: u8 = 0;
const BY_NAME: u8 = 1;
const LONGEST_NAME: usize = 255;
const LONG_NAME: &str = "Hostnames must be less than 256 characters";
const BAD_NAME: &str = "Hostnames may only contain alphanumeric characters, hyphens or dots";
const BAD_ADDRESS: &str = "argument must be an IP address";
const BAD_V4: &str = "Invalid IPv4 address";
const BAD_V6: &str = "Invalid IPv6 address";
const BAD_TITLE: &str = "Announced human node name contained invalid character";
const LAST_NOT_IN_TITLES: u8 = b',';
const NOT_IN_TITLES: &[u8] = b";<=>?@[]^{|}~\\\x7f";
const BAD_FAILOVER: &str = "argument(s) must be one of the following: no, yes, if-empty";
const BAD_ENDPOINT: &str =
    "argument(s) must be one of the following: ip, hostname, unknown-endpoint";
const NOBODY: u8 = 0;
const STOPPED: u8 = 1;
const HERE: u8 = 2;
const ELSEWHERE: u8 = 3;
const GIVING: u8 = 4;
const TAKING: u8 = 5;
const FOLLOWED: u8 = 6;
const HELD: u8 = 7;
pub const HOLD_PAUSE: Duration = Duration::from_millis(1);
const BUS_DISTANCE: u16 = 10_000;
const LONGEST_BEAT: u64 = 100;
const LINK_LIMIT: Duration = Duration::from_secs(1);
const LINK_REST: Duration = Duration::from_secs(60);
const LINK_REST_WHEN_DOWN: Duration = Duration::from_secs(1);
const LINK_BYTES: usize = 32 << 20;
const WAITING_BYTES: usize = 64 << 20;
const LONGEST_TIMEOUT: u64 = u32::MAX as u64;
const LETTER_COST: usize = 100;
const SLOTS_AT_ONCE: usize = 64;
const REMOVED_TOGETHER: usize = 256;
const REMOVE_PAUSE: Duration = Duration::from_micros(50);

pub struct Settings {
    pub bus_port: Option<u16>,
    pub file: String,
}

pub enum Text {
    Name(String),
    Address(Option<IpAddr>),
    SeenV4(String),
    SeenV6(String),
    Title(String),
    Replica(Vec<u8>),
    Failover(u8),
    Endpoint(u8),
}

pub struct Switch {
    name: &'static str,
    is_on: AtomicBool,
}

#[derive(Clone, Default)]
struct Picture {
    bytes: Vec<u8>,
    states: Vec<u8>,
    mine: Vec<bool>,
    health: Option<(bool, bool)>,
    primary: Option<(String, u16)>,
    shard: Option<Id>,
    held: BTreeSet<usize>,
    version: u64,
}

struct State {
    cluster: Cluster,
    file: String,
    next: Picture,
    saved: Picture,
    followed: Option<Id>,
    is_serving: bool,
    is_announced: bool,
    applied: u64,
    applying: usize,
    mine: Vec<bool>,
    lost: BTreeSet<usize>,
    unowned: BTreeSet<usize>,
    is_removing: bool,
    waiting: VecDeque<(u64, Letter)>,
    links: BTreeMap<(IpAddr, u16), Arc<Link>>,
    incoming: Vec<Weak<Incoming>>,
    held: BTreeSet<usize>,
    holds_all: bool,
    runtime: Handle,
}

type Typed = (usize, Arc<Vec<u8>>);

#[derive(Default)]
struct Queue {
    letters: VecDeque<Typed>,
    bytes: usize,
}

#[derive(Default)]
struct Link {
    queue: Mutex<Queue>,
    news: Notify,
    is_open: AtomicBool,
    created: AtomicU64,
    task: OnceLock<AbortHandle>,
}

pub struct Incoming {
    node: Id,
    created: u64,
    task: Arc<OnceLock<AbortHandle>>,
}

struct ShownLink {
    direction: &'static str,
    node: Id,
    created: u64,
    events: &'static str,
    allocated: usize,
    used: usize,
}

impl Switch {
    pub fn set(&self, is_on: bool) {
        self.is_on.store(is_on, Relaxed);
    }

    pub fn is_on(&self) -> bool {
        self.is_on.load(Relaxed)
    }

    pub fn show(&self) -> String {
        ["no", "yes"][usize::from(self.is_on())].into()
    }
}

pub fn find_switch(name: &str) -> Option<&'static Switch> {
    let switches = [
        &NEEDS_ALL_SLOTS,
        &CHANNELS_WHEN_DOWN,
        &READS_WHEN_DOWN,
        &JOINS_TAKERS,
        &FORWARDS,
        &SERVES_STALE,
        &IS_ANNOUNCED,
        &READS_ONLY,
        &IGNORES_LIMIT,
        &STOPS_WRITES,
        &PROTECTS,
        &FLUSHES_LATER,
        &GATHERS_CHANGES,
        &DELETES_LATER,
    ];
    switches.into_iter().find(|switch| switch.name == name)
}

pub fn read_switch(text: &[u8]) -> Result<bool, &'static str> {
    let is_on = text.eq_ignore_ascii_case(b"yes");
    let is_known = is_on || text.eq_ignore_ascii_case(b"no");
    is_known
        .then_some(is_on)
        .ok_or("argument must be 'yes' or 'no'")
}

fn read_name(text: &[u8]) -> Result<Text, &'static str> {
    (text.len() <= LONGEST_NAME)
        .then_some(())
        .ok_or(LONG_NAME)?;
    let is_known = |byte: &u8| byte.is_ascii_alphanumeric() || b"-.".contains(byte);
    text.iter().all(is_known).then_some(()).ok_or(BAD_NAME)?;
    Ok(Text::Name(String::from_utf8_lossy(text).into()))
}

fn read_address(text: &[u8]) -> Result<Text, &'static str> {
    if text.is_empty() {
        return Ok(Text::Address(None));
    }
    let address = str::from_utf8(text).ok().and_then(|text| text.parse().ok());
    Ok(Text::Address(Some(address.ok_or(BAD_ADDRESS)?)))
}

fn read_seen(name: &str, text: &[u8]) -> Result<Text, &'static str> {
    let text = String::from_utf8_lossy(text).into_owned();
    if name == V4_SETTING {
        let is_known = text.is_empty() || text.parse::<Ipv4Addr>().is_ok();
        return is_known.then_some(Text::SeenV4(text)).ok_or(BAD_V4);
    }
    let is_known = text.is_empty() || text.parse::<Ipv6Addr>().is_ok();
    is_known.then_some(Text::SeenV6(text)).ok_or(BAD_V6)
}

fn read_title(text: &[u8]) -> Result<Text, &'static str> {
    let is_wrong = |byte: &u8| *byte <= LAST_NOT_IN_TITLES || NOT_IN_TITLES.contains(byte);
    (!text.iter().any(is_wrong))
        .then_some(())
        .ok_or(BAD_TITLE)?;
    Ok(Text::Title(String::from_utf8_lossy(text).into()))
}

pub fn read_text(name: &str, text: &[u8]) -> Result<Text, &'static str> {
    match name {
        NAME_SETTING => return read_name(text),
        ADDRESS_SETTING => return read_address(text),
        V4_SETTING | V6_SETTING => return read_seen(name, text),
        TITLE_SETTING => return read_title(text),
        REPLICA_SETTING => return Ok(Text::Replica(text.into())),
        _ => {}
    }
    let find = |kinds: [&str; 3]| {
        let is_same = |kind: &str| text.eq_ignore_ascii_case(kind.as_bytes());
        kinds.into_iter().position(is_same).map(|kind| kind as u8)
    };
    if name == FAILOVER_SETTING {
        return Ok(Text::Failover(find(FAILOVERS).ok_or(BAD_FAILOVER)?));
    }
    Ok(Text::Endpoint(find(ENDPOINTS).ok_or(BAD_ENDPOINT)?))
}

pub fn set_text(text: Text) {
    match text {
        Text::Name(name) => *hold(&HOST_NAME) = name,
        Text::Address(address) => *hold(&ADDRESS) = address,
        Text::SeenV4(address) => *hold(&SEEN_V4) = address,
        Text::SeenV6(address) => *hold(&SEEN_V6) = address,
        Text::Title(title) => *hold(&TITLE) = title,
        Text::Replica(host) => replicas::announce_host(host),
        Text::Failover(kind) => STAYS_REPLICA.store(kind, Relaxed),
        Text::Endpoint(kind) => ENDPOINT.store(kind, Relaxed),
    }
}

pub fn show_name() -> String {
    hold(&HOST_NAME).clone()
}

pub fn show_announced_address() -> String {
    let address = *hold(&ADDRESS);
    address.map_or_else(String::new, |address| address.to_string())
}

pub fn show_seen(name: &str) -> String {
    let seen = [&SEEN_V4, &SEEN_V6][usize::from(name == V6_SETTING)];
    hold(seen).clone()
}

pub fn show_title() -> String {
    hold(&TITLE).clone()
}

pub fn show_failover() -> String {
    FAILOVERS[usize::from(STAYS_REPLICA.load(Relaxed))].into()
}

pub fn show_endpoint() -> String {
    ENDPOINTS[usize::from(ENDPOINT.load(Relaxed))].into()
}

fn find_endpoint(place: Place, name: &str) -> Option<String> {
    match ENDPOINT.load(Relaxed) {
        BY_ADDRESS => Some(place.show_address()),
        BY_NAME => Some([name, "?"][usize::from(name.is_empty())].into()),
        _ => None,
    }
}

fn show_details(place: Place, name: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let kind = ENDPOINT.load(Relaxed);
    let has_address = kind != BY_ADDRESS;
    let has_name = kind != BY_NAME && !name.is_empty();
    let details = map(protocol, usize::from(has_address) + usize::from(has_name));
    replies.extend(details.into_bytes());
    let address = place.show_address();
    bulks_alone(&["ip", &address][..2 * usize::from(has_address)], replies)?;
    bulks_alone(&["hostname", name][..2 * usize::from(has_name)], replies)
}

fn find_timeout() -> u64 {
    let timeout = SETTINGS[NODE_TIMEOUT].get() as u64;
    timeout.min(LONGEST_TIMEOUT)
}

pub fn time_limit() -> Duration {
    Duration::from_millis(find_timeout())
}

pub fn follow_settings(held: &mut Locks) -> Option<()> {
    is_on().then(|| change(held, |cluster| Some(cluster.tell_all())))?
}

impl Queue {
    fn push(&mut self, letter: Typed) {
        self.bytes += letter.1.len() + LETTER_COST;
        self.letters.push_back(letter);
        let is_limited = LINK_MEMORY.load(Relaxed) > 0;
        while !is_limited && self.bytes > LINK_BYTES && self.letters.len() > 1 {
            self.pop();
        }
    }

    fn pop(&mut self) -> Option<Typed> {
        let letter = self.letters.pop_front()?;
        self.bytes -= letter.1.len() + LETTER_COST;
        Some(letter)
    }
}

impl Link {
    fn send(&self, letter: Typed) {
        hold(&self.queue).push(letter);
        self.news.notify_one();
    }

    fn take(&self) -> Option<Typed> {
        hold(&self.queue).pop()
    }

    async fn next(&self) -> Typed {
        loop {
            if let Some(letter) = self.take() {
                return letter;
            }
            self.news.notified().await;
        }
    }

    fn show(&self, node: Id) -> ShownLink {
        let queue = hold(&self.queue);
        ShownLink {
            direction: "to",
            node,
            created: self.created.load(Relaxed),
            events: ["w", ""][usize::from(queue.letters.is_empty())],
            allocated: queue.bytes,
            used: queue.bytes - queue.letters.len() * LETTER_COST,
        }
    }
}

impl Incoming {
    fn show(&self) -> ShownLink {
        ShownLink {
            direction: "from",
            node: self.node,
            created: self.created,
            events: "r",
            allocated: 0,
            used: 0,
        }
    }
}

impl State {
    fn note(&mut self, work: impl FnOnce(&mut Cluster) -> Option<Vec<Letter>>) -> Option<()> {
        self.cluster.timeout = find_timeout();
        self.cluster.by_hand_time = SETTINGS[BY_HAND_TIME].get() as u64;
        self.cluster.needs_all_slots = NEEDS_ALL_SLOTS.is_on();
        self.cluster.joins_takers = JOINS_TAKERS.is_on();
        self.cluster.barrier = SETTINGS[BARRIER].get() as usize;
        self.announce()?;
        let letters = work(&mut self.cluster)?;
        self.renew();
        IS_HOLDING.fetch_or(self.is_holding(), Relaxed);
        let version = self.next.version;
        let letters = letters.into_iter().map(|letter| (version, letter));
        self.waiting.extend(letters);
        self.drop_old();
        if self.mine == self.next.mine {
            CONTACT_UNTIL.store(self.cluster.contact_until(), Relaxed);
        }
        Some(())
    }

    /// Takes what the settings say about this server. Without an address it is found again when
    /// another server writes.
    fn announce(&mut self) -> Option<()> {
        let address = *hold(&ADDRESS);
        let [port, bus_port] = [ANNOUNCED_PORT, ANNOUNCED_BUS_PORT].map(|at| SETTINGS[at].get());
        let own = self.cluster.own;
        let me = self.cluster.nodes.get_mut(&self.cluster.me)?;
        me.name = show_name();
        me.seen = Seen {
            port: SETTINGS[SEEN_PORT].get() as u16,
            v4: show_seen(V4_SETTING).parse().ok(),
            v6: show_seen(V6_SETTING).parse().ok(),
            priority: SETTINGS[REPLICA_ORDER].get() as u32,
        };
        me.stays_replica = STAYS_REPLICA.load(Relaxed) == ALWAYS;
        me.place.port = [port as u16, own.port][usize::from(port == 0)];
        me.place.bus_port = [bus_port as u16, own.bus_port][usize::from(bus_port == 0)];
        let found = [me.place.address, own.address][usize::from(self.is_announced)];
        me.place.address = address.unwrap_or(found);
        self.is_announced = address.is_some();
        Some(())
    }

    fn is_holding(&self) -> bool {
        self.cluster.is_holding() | (self.holds_all & !self.held.is_empty())
    }

    fn is_linked(&self, place: &Place) -> bool {
        let link = self.links.get(&(place.address, place.port));
        link.is_some_and(|link| link.is_open.load(Relaxed))
    }

    fn note_incoming(
        &mut self,
        node: Id,
        link: &mut Option<Arc<Incoming>>,
        task: &Arc<OnceLock<AbortHandle>>,
    ) {
        if link.as_ref().is_none_or(|link| link.node != node) {
            OPENED[RECEIVED].fetch_add(link.is_none().into(), Relaxed);
            let created = link.as_ref().map_or(now() as u64, |link| link.created);
            let task = task.clone();
            let new = Arc::new(Incoming {
                node,
                created,
                task,
            });
            self.incoming.push(Arc::downgrade(&new));
            *link = Some(new);
            self.incoming.retain(|link| link.strong_count() > 0);
        }
    }

    fn shown_links(&self) -> Vec<ShownLink> {
        let incoming: Vec<_> = self.incoming.iter().filter_map(Weak::upgrade).collect();
        let places = self.cluster.known_places();
        let links = places.flat_map(|(id, place)| {
            let link = self.links.get(&(place.address, place.port));
            let link =
                link.filter(|link| link.is_open.load(Relaxed) && Arc::strong_count(link) > 1);
            let from = incoming.iter().filter(move |link| link.node == id);
            let to = link.map(|link| link.show(id));
            to.into_iter().chain(from.map(|link| link.show()))
        });
        links.collect()
    }

    fn drop_old(&mut self) {
        let mut bytes = 0;
        let newest = self.waiting.iter().rev().take_while(|(_, letter)| {
            bytes += letter.bytes.len() + LETTER_COST;
            bytes <= WAITING_BYTES
        });
        let old = self.waiting.len() - newest.count();
        self.waiting.drain(..old);
    }

    fn renew(&mut self) {
        let bytes = self.cluster.save();
        let (is_ok, is_holding) = (self.cluster.is_ok(), self.cluster.is_holding());
        let health = Some((is_ok, is_holding));
        let primary = self.cluster.followed_place().map(show_place);
        let is_same = (health, &primary) == (self.next.health, &self.next.primary);
        let is_same = is_same && self.held == self.next.held;
        if bytes != self.next.bytes || !is_same {
            self.next = Picture {
                bytes,
                states: self.find_states(!is_ok, is_holding),
                mine: self.find_mine(),
                health,
                primary,
                shard: self.cluster.followed_shard(),
                held: self.held.clone(),
                version: self.next.version + 1,
            };
        }
    }

    fn find_state(&self, slot: usize, primary: Option<Id>, is_holding: bool) -> u8 {
        let owner = self.cluster.owners[slot];
        let is_here = usize::from(owner == Some(self.cluster.me));
        let open = self.cluster.open.get(&(slot as u16));
        let is_open = open.is_some_and(|open| open.is_taken | primary.is_none());
        let is_open = usize::from(is_open);
        let state = [[ELSEWHERE, TAKING], [HERE, GIVING]][is_here][is_open];
        let is_held = is_holding | self.held.contains(&slot);
        let state = [state, HELD][usize::from(is_held) & is_here];
        let state = [state, FOLLOWED][usize::from(primary.is_some() && owner == primary)];
        state * u8::from(owner.is_some())
    }

    fn find_primary(&self) -> Option<Id> {
        self.cluster.my_primary().map(|primary| primary.id)
    }

    fn find_states(&self, is_stopped: bool, is_holding: bool) -> Vec<u8> {
        let primary = self.find_primary();
        let highest = [u8::MAX, STOPPED][usize::from(is_stopped)];
        let states = (0..SLOTS).map(|slot| self.find_state(slot, primary, is_holding));
        states.map(|state| state.min(highest)).collect()
    }

    fn find_mine(&self) -> Vec<bool> {
        let me = Some(self.cluster.me);
        let owners = self.cluster.owners.iter();
        owners.map(|owner| *owner == me).collect()
    }

    fn has_changed(&self, slot: usize) -> bool {
        let is_same = OWNERS[slot].load(Relaxed) == self.saved.states[slot];
        !is_same | (self.mine[slot] != self.saved.mine[slot])
    }

    fn note_owner(&mut self, slot: usize) -> bool {
        let (state, is_mine) = (self.saved.states[slot], self.saved.mine[slot]);
        let was_mine = mem::replace(&mut self.mine[slot], is_mine);
        let was_unowned = (state != NOBODY) && self.unowned.remove(&slot);
        let is_taken = (was_mine | was_unowned) & !is_mine & (state != NOBODY);
        let is_lost = self.lost.remove(&slot) | is_taken;
        let is_lost = is_lost & self.saved.primary.is_none();
        let can_wait = !is_mine & [ELSEWHERE, STOPPED].contains(&state);
        self.lost.extend((is_lost & can_wait).then_some(slot));
        is_lost & !can_wait
    }

    fn note_foreign(&mut self) {
        if self.applied == self.next.version {
            let foreign = mem::take(&mut self.cluster.foreign).into_iter();
            let is_primary = self.saved.primary.is_none();
            let is_lost = |slot: &usize| {
                let state = OWNERS[*slot].load(Relaxed);
                is_primary & [ELSEWHERE, STOPPED].contains(&state)
            };
            self.lost.extend(foreign.map(usize::from).filter(is_lost));
            self.start_to_remove();
        }
    }

    fn start_to_remove(&mut self) {
        let is_first = !self.lost.is_empty() & !self.is_removing;
        self.is_removing |= is_first;
        is_first.then(|| self.runtime.spawn_blocking(remove_lost));
    }

    fn ends_channels(&self, slot: usize) -> bool {
        let primary = self.cluster.my_primary().map(|primary| primary.id);
        let served = [Some(self.cluster.me), primary];
        self.cluster.owners[slot].is_none_or(|owner| !served.contains(&Some(owner)))
    }

    fn follow(&mut self) -> Option<()> {
        let primary = self.saved.primary.clone();
        let is_due = primary.is_none() || !(0..SLOTS).any(is_here);
        is_due.then(|| {
            let before = mem::replace(&mut self.followed, self.saved.shard);
            replicas::follow_in_cluster(primary, before == self.saved.shard)
        });
        Some(())
    }

    fn settle(&mut self, version: u64) {
        self.applied = self.applied.max(version);
        let is_ok = self.saved.health.is_some_and(|(is_ok, _)| is_ok);
        let is_newest = self.saved.version == version;
        self.is_serving = [self.is_serving, is_ok][usize::from(is_newest)];
    }

    fn deliver(&mut self) -> Option<()> {
        let applied = self.applied;
        while let Some((_, letter)) = self
            .waiting
            .pop_front_if(|(version, _)| *version <= applied)
        {
            let bytes = Arc::new(build(&[MESSAGE, &letter.bytes])?);
            self.send(letter.place, (letter.find_type(), bytes));
        }
        Some(())
    }

    fn end_link(&mut self, place: Place) {
        let link = self.links.remove(&(place.address, place.port));
        link.iter()
            .filter_map(|link| link.task.get())
            .for_each(AbortHandle::abort);
    }

    fn end_overfull(&mut self) {
        let limit = LINK_MEMORY.load(Relaxed);
        let is_over = |link: &Link| limit > 0 && hold(&link.queue).bytes > limit;
        for (_, link) in self.links.extract_if(.., |_, link| is_over(link)) {
            link.task.get().into_iter().for_each(AbortHandle::abort);
            OVERFULL.fetch_add(1, Relaxed);
        }
    }

    fn end_incoming(&self, node: Id) {
        let incoming = self.incoming.iter().filter_map(Weak::upgrade);
        let incoming = incoming.filter(|link| link.node == node);
        incoming.for_each(|link| link.task.get().into_iter().for_each(AbortHandle::abort));
    }

    fn send(&mut self, place: Place, letter: Typed) {
        self.links.retain(|_, link| Arc::strong_count(link) > 1);
        let address = (place.address, place.port);
        let link = self.links.entry(address).or_insert_with(|| {
            let link = Arc::new(Link::default());
            let task = self.runtime.spawn(carry(address, link.clone()));
            link.task.get_or_init(|| task.abort_handle());
            link
        });
        link.send(letter);
    }
}

pub fn build(words: &[&[u8]]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    bulks('*', words.len(), words.iter(), &mut bytes)?;
    Some(bytes)
}

fn find_rest(stream: &Option<TcpStream>) -> Duration {
    [LINK_REST_WHEN_DOWN, LINK_REST][usize::from(stream.is_some())]
}

fn is_open(stream: &TcpStream) -> bool {
    let mut rest = [0; 64];
    let mut read = Ok(1);
    while matches!(read, Ok(1..)) {
        read = stream.try_read(&mut rest);
    }
    read.is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
}

async fn carry(address: (IpAddr, u16), link: Arc<Link>) {
    let mut stream = None;
    while let Ok((kind, letter)) = timeout(find_rest(&stream), link.next()).await {
        stream = stream.filter(is_open);
        link.is_open.store(stream.is_some(), Relaxed);
        if stream.is_none() {
            let opened = timeout(LINK_LIMIT, connect(address)).await;
            stream = opened.ok().and_then(Result::ok);
            link.created.store(now() as u64, Relaxed);
            OPENED[SENT].fetch_add(stream.is_some().into(), Relaxed);
        }
        let Some(open) = stream.take() else {
            *hold(&link.queue) = Queue::default();
            continue;
        };
        let sent = timeout(LINK_LIMIT, write(open, &letter)).await;
        stream = sent.ok().and_then(Result::ok);
        link.is_open.store(stream.is_some(), Relaxed);
        COUNTS[SENT][kind].fetch_add(stream.is_some().into(), Relaxed);
    }
}

/// The command that logs in to another server of the cluster. Empty without a password.
pub fn build_login() -> Vec<u8> {
    let login = replicas::list_login();
    let words: Vec<_> = iter::once(&b"AUTH"[..])
        .chain(login.iter().map(Vec::as_slice))
        .collect();
    let request = build(&words).filter(|_| !login.is_empty());
    request.unwrap_or_default()
}

async fn connect(address: (IpAddr, u16)) -> io::Result<TcpStream> {
    let mut stream = source::connect(address).await?;
    stream.set_nodelay(true)?;
    stream.write_all(&build_login()).await?;
    Ok(stream)
}

async fn write(mut stream: TcpStream, letter: &[u8]) -> io::Result<TcpStream> {
    stream.write_all(letter).await?;
    Ok(stream)
}

fn write_file(file: &str, bytes: &[u8]) -> io::Result<()> {
    let new = format!("{file}.new");
    let mut written = File::create(&new)?;
    written.write_all(bytes)?;
    written.sync_all()?;
    fs::rename(new, file)?;
    let whole = path::absolute(file)?;
    whole
        .parent()
        .map_or(Ok(()), |directory| File::open(directory)?.sync_all())
}

pub fn start(port: u16, settings: Settings) -> crate::Result<Runtime> {
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let place = Place {
        address: Ipv6Addr::UNSPECIFIED.into(),
        port,
        bus_port: settings.bus_port.unwrap_or(port.wrapping_add(BUS_DISTANCE)),
    };
    let file = settings.file;
    if !fs::exists(&file)? {
        write_file(&file, &Message::new(new_id(), new_id(), place).write())?;
    }
    let saved = fs::read(&file)?;
    let time = now() as u64;
    let cluster = Cluster::load(
        &saved,
        find_timeout(),
        NEEDS_ALL_SLOTS.is_on(),
        JOINS_TAKERS.is_on(),
        time,
    );
    let mut cluster = cluster.ok_or("the file of the cluster cannot be read")?;
    cluster.own = place;
    let me = cluster.nodes.get_mut(&cluster.me);
    me.ok_or("the file of the cluster has no server")?.place = place;
    let mut state = State {
        cluster,
        file,
        next: Picture::default(),
        saved: Picture {
            bytes: saved,
            ..Picture::default()
        },
        followed: None,
        is_serving: false,
        is_announced: false,
        applied: 0,
        applying: 0,
        mine: Vec::new(),
        lost: BTreeSet::new(),
        unowned: BTreeSet::new(),
        is_removing: false,
        waiting: VecDeque::new(),
        links: BTreeMap::new(),
        incoming: Vec::new(),
        held: BTreeSet::new(),
        holds_all: false,
        runtime: runtime.handle().clone(),
    };
    state.renew();
    STATE.get_or_init(|| Mutex::new(state));
    let entered = runtime.enter();
    write_changes().ok_or("cannot write the file of the cluster")?;
    let mut state = STATE.get().map(hold).ok_or("the cluster has no state")?;
    for (slot, state) in OWNERS.iter().zip(&state.saved.states) {
        slot.store(*state, Relaxed);
    }
    state.mine = state.saved.mine.clone();
    state.settle(1);
    CONTACT_UNTIL.store(state.cluster.contact_until(), Relaxed);
    drop(state);
    IS_ON.store(true, Relaxed);
    drop(entered);
    runtime.spawn(beat());
    Ok(runtime)
}

fn has_old_data() -> bool {
    let [factor, pause] = [VALIDITY, PING_PERIOD].map(|at| SETTINGS[at].get() as u64);
    let longest = find_timeout() * (factor + 1) + pause * 1000;
    let silence = replicas::find_silence().filter(|_| factor > 0);
    silence.is_some_and(|silence| silence > Duration::from_millis(longest))
}

async fn beat() {
    loop {
        let offset = replicas::find_offset();
        let is_old = has_old_data();
        step(|cluster| {
            cluster.is_old = is_old;
            cluster.offset = offset;
            Some(cluster.tick(now() as u64))
        });
        let state = STATE.get().into_iter();
        state.for_each(|state| hold(state).end_overfull());
        slot_moves::end_silent();
        let pause = (find_timeout() / 10).clamp(1, LONGEST_BEAT);
        sleep(Duration::from_millis(pause)).await;
    }
}

fn step(work: impl FnOnce(&mut Cluster) -> Option<Vec<Letter>>) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    let before = state.next.version;
    state.note(work)?;
    let version = state.next.version;
    let is_free = (version > before) | (state.applying == 0);
    if (state.applied < version) & is_free {
        state.applying += 1;
        spawn_blocking(move || {
            apply(version, &mut Locks::new(0));
            STATE.get().map(|state| hold(state).applying -= 1)
        });
    }
    state.note_foreign();
    state.deliver()
}

fn change(held: &mut Locks, work: impl FnOnce(&mut Cluster) -> Option<Vec<Letter>>) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    state.note(work)?;
    let version = state.next.version;
    drop(state);
    apply(version, held)
}

fn write_changes() -> Option<()> {
    let _writing = hold(&WRITING);
    let state = STATE.get()?.lock().ok()?;
    let next = state.next.clone();
    let file = (next.bytes != state.saved.bytes).then(|| state.file.clone());
    drop(state);
    let written = file.map_or(Ok(()), |file| write_file(&file, &next.bytes));
    let mut state = STATE.get()?.lock().ok()?;
    let kept = state.waiting.len() * usize::from(written.is_ok());
    state.waiting.truncate(kept);
    written.ok()?;
    state.saved = next;
    state.follow()
}

fn write_at_once() -> Option<io::Result<()>> {
    let _writing = hold(&WRITING);
    let state = hold(STATE.get()?);
    let (file, bytes) = (state.file.clone(), state.next.bytes.clone());
    drop(state);
    let written = write_file(&file, &bytes);
    if written.is_ok() {
        hold(STATE.get()?).saved.bytes = bytes;
    }
    Some(written)
}

fn save_file(replies: &mut Vec<u8>) -> Option<()> {
    let reply = write_at_once()?.map_or_else(
        |error| {
            let error = error.to_string();
            let reason = error.split(" (os error").next().unwrap_or_default();
            format!("-ERR error saving the cluster node config: {reason}\r\n")
        },
        |()| "+OK\r\n".into(),
    );
    replies.extend(reply.into_bytes());
    Some(())
}

fn show_place(place: Place) -> (String, u16) {
    (place.show_address(), place.port)
}

fn apply(version: u64, held: &mut Locks) -> Option<()> {
    write_changes()?;
    let state = STATE.get()?.lock().ok()?;
    let count = SLOTS * usize::from(state.applied < version);
    let changed = (0..count).filter(|slot| state.has_changed(*slot));
    let changed: Vec<_> = changed.collect();
    drop(state);
    let changed = changed.into_iter();
    let (first, rest): (Vec<_>, Vec<_>) = changed.partition(|slot| held.tables.has(*slot));
    change_slots(&first, held)?;
    held.let_go();
    for slots in rest.chunks(SLOTS_AT_ONCE) {
        change_slots(slots, &mut Locks::new(0))?;
    }
    let mut state = STATE.get()?.lock().ok()?;
    state.follow()?;
    state.settle(version);
    let is_behind = state.applied < state.next.version;
    IS_HOLDING.store(is_behind | state.is_holding(), Relaxed);
    state.start_to_remove();
    let has_taker = state.cluster.has_taker();
    has_taker.then(|| state.runtime.spawn_blocking(join_taker));
    state.deliver()
}

fn join_taker() -> Option<()> {
    let mut held = Locks::new(0);
    let counts = lock_and_count(0..SLOTS, &mut held)?;
    change(&mut held, |cluster| {
        cluster.join_taker(&counts)?;
        Some(cluster.tell_all())
    })
}

pub fn remove_unowned() -> Option<()> {
    let state = STATE.get()?.lock().ok()?;
    let is_primary = state.saved.primary.is_none();
    let is_foreign = |slot: &usize| {
        let is_open = state.cluster.open.contains_key(&(*slot as u16));
        is_primary & !is_open & !state.mine[*slot] & (state.saved.states[*slot] != NOBODY)
    };
    let slots: Vec<_> = (0..SLOTS).filter(is_foreign).collect();
    drop(state);
    let mut held = Locks::new(0);
    for slot in slots {
        keys::remove_from(slot, usize::MAX, &mut held)?;
    }
    let counts = lock_and_count(0..SLOTS, &mut held)?;
    let mut state = STATE.get()?.lock().ok()?;
    let counts = counts.iter().zip(&state.saved.states).enumerate();
    let unowned = counts.filter(|(_, (count, owner))| (**count > 0) & (**owner == NOBODY));
    state.unowned = unowned.map(|(slot, _)| slot).collect();
    Some(())
}

fn find_lost() -> Option<usize> {
    let mut state = hold(STATE.get()?);
    let slot = state.lost.first().copied();
    state.is_removing = slot.is_some();
    slot
}

fn remove_lost() {
    while let Some(slot) = find_lost() {
        if remove_part(slot) != Some(0) {
            thread::sleep(REMOVE_PAUSE);
        }
    }
}

fn remove_part(slot: usize) -> Option<usize> {
    let mut held = Locks::new(0);
    keys::lock([slot].into_iter(), &mut held)?;
    let is_lost = hold(STATE.get()?).lost.contains(&slot) && !replicas::is_following();
    let count = REMOVED_TOGETHER * usize::from(is_lost);
    let removed = keys::remove_from(slot, count, &mut held)?;
    if removed.len() < REMOVED_TOGETHER {
        hold(STATE.get()?).lost.remove(&slot);
    }
    drop(held);
    Some(removed.len())
}

fn find_delay() -> u64 {
    (now() as u64).saturating_sub(CONTACT_UNTIL.load(Relaxed))
}

fn is_late() -> bool {
    find_delay() > 0
}

pub fn is_holding(name: &[u8]) -> bool {
    IS_HOLDING.load(Relaxed) || migrate::is_holding(name)
}

pub async fn wait_to_write(name: &[u8], changes_data: bool) {
    while changes_data && is_holding(name) {
        Box::pin(sleep(HOLD_PAUSE)).await;
    }
}

fn change_slots(slots: &[usize], held: &mut Locks) -> Option<()> {
    keys::lock(slots.iter().copied(), held)?;
    let mut state = STATE.get()?.lock().ok()?;
    let mut counts = Vec::new();
    for slot in slots {
        OWNERS[*slot].store(state.saved.states[*slot], Relaxed);
        counts.push(usize::MAX * usize::from(state.note_owner(*slot)));
    }
    let ended = slots.iter().copied();
    let ended = ended.filter(|slot| state.ends_channels(*slot)).collect();
    drop(state);
    channels::end_sharded(&ended)?;
    slot_stats::forget(ended.into_iter());
    for (slot, count) in slots.iter().zip(counts) {
        keys::remove_from(*slot, count, held)?;
    }
    for slot in slots {
        let state = OWNERS[*slot].load(Relaxed);
        if [ELSEWHERE, NOBODY, FOLLOWED].contains(&state) {
            let keeps_readers = state == FOLLOWED;
            let refuse_to = |is_v6| refuse(*slot, state, is_v6);
            blocking::send_away(*slot, keeps_readers, refuse_to, held)?;
        }
    }
    Some(())
}

pub fn reset_counts() {
    let counts = COUNTS.iter().flatten();
    let counts = counts.chain(&OPENED).chain([&OVERFULL]);
    counts.for_each(|count| count.store(0, Relaxed));
}

fn show_counts() -> String {
    let mut text = String::new();
    for (counts, direction) in COUNTS.iter().zip(["sent", "received"]) {
        let counts = counts.each_ref().map(|count| count.load(Relaxed));
        let shown = TYPES.iter().zip(&counts).filter(|(_, count)| **count > 0);
        let lines = shown
            .map(|(name, count)| format!("cluster_stats_messages_{name}_{direction}:{count}\r\n"));
        text.extend(lines);
        let sum: u64 = counts.iter().sum();
        text += &format!("cluster_stats_messages_{direction}:{sum}\r\n");
    }
    let closed = OVERFULL.load(Relaxed);
    let [to, from] = OPENED.each_ref().map(|count| count.load(Relaxed));
    text + &format!(
        "total_cluster_links_buffer_limit_exceeded:{closed}\r\n\
        total_cluster_links_established_inbound:{from}\r\n\
        total_cluster_links_established_outbound:{to}\r\n"
    )
}

pub fn describe() -> Option<String> {
    let state = STATE.get()?.lock().ok()?;
    let is_ok = state.is_serving && !is_late();
    Some(state.cluster.show_information(is_ok) + &show_counts())
}

pub fn drop_messages(kind: i64) {
    DROPPED.store(kind, Relaxed);
}

pub fn close_at_drops(is_on: bool) {
    CLOSES_AT_DROPS.store(is_on, Relaxed);
}

fn is_dropped(kind: usize) -> bool {
    COUNTS[RECEIVED][kind].fetch_add(1, Relaxed);
    [kind as i64, DROPS_ALL].contains(&DROPPED.load(Relaxed))
}

pub fn end_links(direction: &[u8], name: &[u8]) -> Result<(), String> {
    let mut state = STATE.get().map(hold).ok_or(NO_CLUSTER)?;
    let node = find_node(&state.cluster, name, "Unknown node")?;
    (node != state.cluster.me)
        .then_some(())
        .ok_or(LINKS_TO_MYSELF)?;
    let way = direction.to_ascii_lowercase();
    let is_known = [b"to".as_slice(), b"from", b"all"].contains(&&*way);
    let shown = String::from_utf8_lossy(direction);
    let error = format!("-ERR Unknown direction {shown}\r\n");
    is_known.then_some(()).ok_or(error)?;
    let place = state.cluster.find_place(node).filter(|_| way != b"from");
    place.into_iter().for_each(|place| state.end_link(place));
    let from = (way != b"to").then_some(node);
    from.into_iter().for_each(|node| state.end_incoming(node));
    Ok(())
}

pub fn receive(
    words: &[Key],
    stream: &TcpStream,
    link: &mut Option<Arc<Incoming>>,
    task: &Arc<OnceLock<AbortHandle>>,
) -> Option<()> {
    let after_drop = || (!CLOSES_AT_DROPS.load(Relaxed)).then_some(());
    match words {
        [bytes] => {
            let message = Message::read_letter(bytes)?;
            let (from, is_hold) = (message.from, message.kind == HOLD);
            let mut state = hold(STATE.get()?);
            state.note_incoming(from, link, task);
            if is_dropped(find_type(message.kind)) {
                let is_kept = after_drop();
                let place = is_kept.is_none().then_some(message.place);
                place.into_iter().for_each(|place| state.end_link(place));
                return is_kept;
            }
            drop(state);
            let here = stream.local_addr().ok()?.ip().to_canonical();
            let there = stream.peer_addr().ok()?.ip().to_canonical();
            let offset = replicas::find_offset();
            let work = |cluster: &mut Cluster| {
                cluster.offset = offset;
                cluster.receive(message, [here, there], now() as u64)
            };
            if !is_hold {
                step(work);
            } else {
                change(&mut Locks::new(0), work);
                change(&mut Locks::new(0), |cluster| {
                    cluster.offset = replicas::find_offset();
                    cluster.tell_ready(from)
                });
            }
        }
        words if is_dropped([PUBLISHED, PUBLISHED_IN_SHARD][usize::from(words.len() > 2)]) => {
            return after_drop();
        }
        [channel, text, _] => channels::publish_sharded(channel, text, &mut Vec::new())?,
        words => {
            let (channel, text) = (words.first()?, words.get(1)?);
            channels::publish(channel, text, &mut Vec::new())?;
        }
    }
    Some(())
}

pub fn publish(name: &[u8], channel: &[u8], text: &[u8]) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    let words = [MESSAGE, channel, text, name];
    let (places, count, kind) = if commands::names_channels(name) {
        (state.cluster.others_of_shard(), 4, PUBLISHED_IN_SHARD)
    } else {
        (state.cluster.others(), 3, PUBLISHED)
    };
    let bytes = Arc::new(build(&words[..count])?);
    for place in places {
        state.send(place, (kind, bytes.clone()));
    }
    Some(())
}

pub fn run_beside(work: impl Future<Output = ()> + Send + 'static) {
    let runtime = STATE.get().map(|state| hold(state).runtime.clone());
    runtime.map(|runtime| {
        let inner = runtime.clone();
        runtime.spawn_blocking(move || inner.block_on(work))
    });
}

pub fn my_id() -> Id {
    STATE
        .get()
        .map_or(Id([0; 20]), |state| hold(state).cluster.me)
}

pub fn find_known(name: &[u8]) -> Option<Id> {
    let state = hold(STATE.get()?);
    find_target(&state.cluster, name, "").ok()
}

pub fn find_address(id: Id) -> Option<String> {
    let place = hold(STATE.get()?).cluster.find_place(id)?;
    Some(format!("{}:{}", place.show_address(), place.port))
}

pub fn silence() -> Duration {
    Duration::from_millis(find_timeout())
}

pub fn can_take() -> bool {
    STATE
        .get()
        .is_some_and(|state| !hold(state).cluster.is_replica())
}

pub fn owns(slots: &[usize], id: Id) -> bool {
    let owners = STATE.get().map(|state| hold(state).cluster.owners.clone());
    owners.is_some_and(|owners| slots.iter().all(|slot| owners[*slot] == Some(id)))
}

pub fn hold_slots(slots: &[usize]) -> Option<bool> {
    let mut state = hold(STATE.get()?);
    state.held.extend(slots);
    state.holds_all = true;
    HOLDS_SOME.store(true, Relaxed);
    drop(state);
    change(&mut Locks::new(0), |cluster| {
        cluster.forget_taken(slots);
        Some(Vec::new())
    })?;
    Some(slots.iter().all(|slot| OWNERS[*slot].load(Relaxed) == HELD))
}

pub fn hold_others(is_wanted: bool) -> Option<()> {
    hold(STATE.get()?).holds_all = is_wanted;
    change(&mut Locks::new(0), |_| Some(Vec::new()))
}

pub fn end_hold(slots: &[usize], target: Option<Id>) -> Option<()> {
    let mut state = hold(STATE.get()?);
    slots.iter().for_each(|slot| {
        state.held.remove(slot);
    });
    let me = state.cluster.me;
    state.note(|cluster| {
        let mine = slots
            .iter()
            .filter(|slot| cluster.owners[**slot] == Some(me));
        for (slot, target) in mine
            .copied()
            .zip(target.into_iter().cycle())
            .collect::<Vec<_>>()
        {
            cluster.give(slot, target, now() as u64);
        }
        Some(cluster.tell_all())
    })?;
    let version = state.next.version;
    drop(state);
    apply(version, &mut Locks::new(0))?;
    let state = hold(STATE.get()?);
    HOLDS_SOME.store(!state.held.is_empty(), Relaxed);
    Some(())
}

pub fn take_slots(slots: &[usize], staged: slot_moves::Staged, held: &mut Locks) -> Option<()> {
    for slot in slots {
        keys::remove_from(*slot, usize::MAX, held)?;
    }
    for (key, (value, expiry, _)) in staged {
        let hash = hash_key(&key);
        lock_shard(hash, held)?.insert_unless_past(hash, key, value, expiry);
    }
    let mut state = hold(STATE.get()?);
    slots.iter().for_each(|slot| {
        state.lost.remove(slot);
        state.unowned.remove(slot);
    });
    state.note(|cluster| {
        let (me, now) = (cluster.me, now() as u64);
        slots.iter().for_each(|slot| cluster.give(*slot, me, now));
        Some(cluster.tell_all())
    })?;
    let version = state.next.version;
    drop(state);
    apply(version, held)
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn is_here(slot: usize) -> bool {
    [HERE, GIVING, HELD].contains(&OWNERS[slot].load(Relaxed))
}

pub fn is_leaving(slot: usize) -> bool {
    OWNERS[slot].load(Relaxed) == GIVING
}

pub fn is_unheld(slot: Option<usize>) -> bool {
    !HOLDS_SOME.load(Relaxed) && slot.is_some_and(|slot| OWNERS[slot].load(Relaxed) == HERE)
}

pub fn find_reached(host: &str, port: u16) -> (String, u16) {
    let state = STATE.get().map(hold);
    let mut nodes = state.iter().flat_map(|state| state.cluster.nodes.values());
    let is_there = |node: &&Node| {
        [false, true].into_iter().any(|is_v6| {
            let place = node.place.seen_as(node.seen, is_v6);
            let shown = find_endpoint(place, &node.name);
            (shown.as_deref(), place.port) == (Some(host), port)
        })
    };
    let found = nodes.find(is_there).map(|node| show_place(node.place));
    found.unwrap_or((host.into(), port))
}

fn point_to(slot: usize, state: u8, is_v6: bool) -> Option<String> {
    let held = STATE.get()?.lock().ok()?;
    let cluster = &held.cluster;
    let is_other = |id: &Id| *id != cluster.me;
    let (word, id) = match state {
        ELSEWHERE | TAKING | FOLLOWED => ("MOVED", cluster.owners[slot]?),
        NOBODY => ("MOVED", cluster.owners[slot].filter(is_other)?),
        GIVING => {
            let moved = ("MOVED", cluster.owners[slot]?);
            let open = cluster.open.get(&(slot as u16));
            open.map_or(moved, |open| ("ASK", open.other))
        }
        _ => return None,
    };
    let place = cluster.find_place(id)?;
    let place = place.seen_as(cluster.find_seen(id), is_v6);
    let address = find_endpoint(place, cluster.name_of(id)).unwrap_or_default();
    Some(format!("-{word} {slot} {address}:{}\r\n", place.port))
}

fn find_server(slot: usize) -> Option<u8> {
    let state = STATE.get()?.lock().ok()?;
    let is_open = state.cluster.open.contains_key(&(slot as u16));
    let other = [ELSEWHERE, TAKING][usize::from(is_open)];
    Some([HERE, other][usize::from(state.ends_channels(slot))])
}

fn find_state_when_down(slot: usize) -> Option<u8> {
    let state = STATE.get()?.lock().ok()?;
    Some(state.find_state(slot, state.find_primary(), state.is_holding()))
}

pub fn is_down_for(key: Option<&Key>) -> bool {
    let is_stopped = |key: &Key| OWNERS[find_slot(key)].load(Relaxed) == STOPPED;
    is_on() && (is_late() || key.is_some_and(is_stopped))
}

pub fn list_served(slots: RangeInclusive<usize>) -> Option<Vec<usize>> {
    let state = STATE.get()?.lock().ok()?;
    Some(slots.filter(|slot| !state.ends_channels(*slot)).collect())
}

fn is_giving(slot: usize) -> Option<bool> {
    let state = STATE.get()?.lock().ok()?;
    Some(state.cluster.open.contains_key(&(slot as u16)))
}

fn refuse(slot: usize, state: u8, is_v6: bool) -> String {
    let refused = [NOT_SERVED, HELD_BACK][usize::from(state == HELD)];
    point_to(slot, state, is_v6).unwrap_or(refused.into())
}

pub fn lock_open(name: &[u8], request: &[Key], held: &mut Locks) -> Option<()> {
    let mut keys = commands::find_valid_keys(name, request)?;
    let slot = find_slot(keys.next()?);
    let is_alone = keys.next().is_none();
    keys::lock_sorted([held.database * SHARDS + slot].into_iter(), held)?;
    let is_open = is_alone && OWNERS[slot].load(Relaxed) == HERE && !is_late();
    (is_open && !is_holding(name) && !migrate::holds(name, request, held)).then_some(())
}

pub fn check_keys(
    name: &[u8],
    keys: &[&Key],
    [is_asking, ignores_missing]: [bool; 2],
    client: &Client,
    changes_data: bool,
    held: &mut Locks,
) -> Option<Result<(), String>> {
    let is_reading = client.is_reading;
    let is_asking = is_asking && (is_reading || !replicas::is_following());
    let is_reading = is_reading || commands::names_channels(name);
    let is_reading = is_reading || name == b"EXEC" && ignores_missing;
    let mut slots = keys.iter().map(|key| find_slot(key));
    let Some(slot) = slots.next() else {
        return Some(Ok(()));
    };
    if slots.any(|other| other != slot) {
        return Some(Err(TWO_SLOTS.into()));
    }
    keys::lock([slot].into_iter(), held)?;
    let state = OWNERS[slot].load(Relaxed);
    let is_for_shard = commands::names_channels(name);
    let delay = *held.delay.get_or_insert_with(find_delay);
    let is_late = delay > 0 && (changes_data || scripts::may_write(name));
    let is_late = is_late || delay > find_timeout();
    if is_late && state != NOBODY || state == STOPPED {
        let allowed = [&READS_WHEN_DOWN, &CHANNELS_WHEN_DOWN][usize::from(is_for_shard)];
        let refused = [DOWN, ONLY_READS][usize::from(allowed.is_on())];
        if changes_data || refused == DOWN {
            return Some(Err(refused.into()));
        }
    }
    let state = match (state, is_for_shard) {
        (STOPPED, true) => find_server(slot)?,
        (STOPPED, false) => find_state_when_down(slot)?,
        _ => state,
    };
    let is_followed = is_reading && state == FOLLOWED;
    let is_readable = !changes_data && (is_followed || state == HELD);
    if state == HERE {
        return Some(Ok(()));
    }
    if name == b"MOVE" && [GIVING, TAKING].contains(&state) {
        return Some(Err(TRY_AGAIN.into()));
    }
    let table = lock_shard((slot as u64) << 32, held)?;
    let is_missing = |key: &&&Key| table.get(hash_key(key), key).is_none();
    let missing = keys.iter().filter(is_missing);
    let missing = missing.filter(|key| !table.leaving.contains(**key)).count();
    let needs_keys = name != b"MIGRATE" && !TAKE_NO_KEYS.contains(&name);
    let missing = missing * usize::from(needs_keys && !ignores_missing);
    let is_sent = (is_readable || is_followed) && missing > 0 && is_giving(slot)?;
    if is_readable && !is_sent {
        return Some(Ok(()));
    }
    let state = [state, GIVING][usize::from(is_sent)];
    let is_open = state == GIVING || state == TAKING && (is_asking || name == b"MIGRATE");
    let is_alone = keys.iter().all(|key| *key == keys[0]);
    let is_answered = missing == 0 || state == TAKING && is_alone;
    let is_mixed = state == TAKING || missing < keys.len();
    Some(match (is_open, is_answered, is_mixed) {
        (true, true, _) => Ok(()),
        (true, _, true) => Err(TRY_AGAIN.into()),
        _ => Err(refuse(slot, state, client.listed.is_v6())),
    })
}

fn change_owners(cluster: &mut Cluster, subcommand: &[u8], words: &[Key]) -> Result<(), String> {
    let step = 1 + usize::from(subcommand.ends_with(b"RANGE"));
    let half = [HALF_ADDED, HALF_DELETED][usize::from(subcommand.starts_with(b"DEL"))];
    let is_whole = words.len().is_multiple_of(step);
    is_whole.then_some(()).ok_or(half)?;
    let is_primary = cluster.my_primary().is_none();
    let refused = SLOTS_OF_REPLICA[step - 1];
    is_primary.then_some(()).ok_or(refused)?;
    let is_added = subcommand.starts_with(b"ADD");
    let mut changed = BTreeSet::new();
    for range in words.chunks(step) {
        let first = read_slot(&range[0], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let last = read_slot(&range[step - 1], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let error =
            format!("-ERR start slot number {first} is greater than end slot number {last}\r\n");
        (first <= last).then_some(()).ok_or(error)?;
        for slot in first..=last {
            let state = ["unassigned", "busy"][usize::from(is_added)];
            let refused = format!("-ERR Slot {slot} is already {state}\r\n");
            let is_free = cluster.owners.get(slot) == Some(&None);
            (is_free == is_added).then_some(()).ok_or(refused)?;
            let twice = format!("-ERR Slot {slot} specified multiple times\r\n");
            changed.insert(slot).then_some(()).ok_or(twice)?;
        }
    }
    if is_added {
        for slot in changed {
            cluster.give(slot, cluster.me, now() as u64);
        }
    } else {
        cluster.delete_slots(changed.into_iter());
    }
    Ok(())
}

fn find_node(cluster: &Cluster, name: &[u8], start: &str) -> Result<Id, String> {
    let mut ids = cluster.known_places().map(|(id, _)| id);
    let id = ids.find(|id| id.to_string().as_bytes() == name);
    let name = String::from_utf8_lossy(name);
    id.ok_or(format!("-ERR {start} {name}\r\n"))
}

fn find_target(cluster: &Cluster, name: &[u8], start: &str) -> Result<Id, String> {
    let id = find_node(cluster, name, start)?;
    let is_primary = cluster.is_primary(id);
    Ok(is_primary.then_some(id).ok_or(TO_REPLICA)?)
}

fn set_slot(cluster: &mut Cluster, words: &[Key], count: usize) -> Result<(), String> {
    let is_primary = !cluster.is_replica();
    is_primary.then_some(()).ok_or(SET_BY_REPLICA)?;
    let slot = read_slot(&words[0], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
    let is_moving = slot_moves::is_moving(slot);
    (!is_moving).then_some(()).ok_or(EXPORTED)?;
    let is_mine = cluster.owners[slot] == Some(cluster.me);
    let action = words[1].to_ascii_uppercase();
    match (&*action, &words[2..]) {
        (b"STABLE", []) => {
            cluster.open.remove(&(slot as u16));
        }
        (b"NODE", [name]) => {
            let id = find_target(cluster, name, "Unknown node")?;
            let error = format!(
                "-ERR Can't assign hashslot {slot} to a different node \
                while I still hold keys for this hash slot.\r\n"
            );
            let is_kept = is_mine && id != cluster.me && count > 0;
            (!is_kept).then_some(()).ok_or(error)?;
            cluster.give(slot, id, now() as u64);
        }
        (b"IMPORTING" | b"MIGRATING", [name]) => {
            let is_taken = &*action == b"IMPORTING";
            let state = ["not", "already"][usize::from(is_taken)];
            let error = format!("-ERR I'm {state} the owner of hash slot {slot}\r\n");
            (is_mine != is_taken).then_some(()).ok_or(error)?;
            let other = find_target(cluster, name, "I don't know about node")?;
            (other != cluster.me).then_some(()).ok_or(TO_MYSELF)?;
            cluster.open.insert(slot as u16, Open { other, is_taken });
        }
        _ => return Err(BAD_ACTION.into()),
    }
    Ok(())
}

pub fn check_moves(words: &[Key]) -> Result<(), String> {
    let cluster = STATE.get().map(hold);
    cluster.map_or(Ok(()), |state| slot_moves::check(&state.cluster, words))
}

fn forget(cluster: &mut Cluster, name: &[u8]) -> Result<(), String> {
    let now = now() as u64;
    if cluster.has_forgotten(name, now) {
        return Ok(());
    }
    let id = find_node(cluster, name, "Unknown node")?;
    (id != cluster.me).then_some(()).ok_or(FORGET_MYSELF)?;
    let me = cluster.nodes.get(&cluster.me);
    let followed = me.and_then(|me| me.primary);
    (followed != Some(id)).then_some(()).ok_or(FORGET_PRIMARY)?;
    cluster.forget_everywhere(id, now);
    Ok(())
}

fn leaves_primary(words: &[Key]) -> bool {
    matches!(words, [no, one] if no.eq_ignore_ascii_case(b"NO") && one.eq_ignore_ascii_case(b"ONE"))
}

fn replicate(cluster: &mut Cluster, words: &[Key], count: usize) -> Result<(), String> {
    if leaves_primary(words) {
        cluster.leave_primary(new_id());
        return Ok(());
    }
    let [name] = words else {
        return Err(NOT_ONE_NODE.into());
    };
    let has_slots = cluster.has_slots(cluster.me);
    let is_free = cluster.is_replica() || count == 0 && !has_slots;
    let is_free = is_free.then_some(()).ok_or(FOLLOW_WITH_DATA);
    if let Some(id) = cluster.find_met(name) {
        is_free?;
        cluster.follow_met(id);
        return Ok(());
    }
    let id = find_node(cluster, name, "Unknown node")?;
    (id != cluster.me).then_some(()).ok_or(FOLLOW_MYSELF)?;
    let is_primary = cluster.nodes[&id].primary.is_none();
    is_primary.then_some(()).ok_or(FOLLOW_REPLICA)?;
    is_free?;
    cluster.follow(id);
    Ok(())
}

fn fail_over(cluster: &mut Cluster, words: &[Key]) -> Result<(), String> {
    let option = words.first().map(|word| word.to_ascii_uppercase());
    let now = now() as u64;
    let primary = cluster.my_primary().ok_or(NOT_A_REPLICA);
    let is_down = primary.map(|primary| cluster.is_silent(primary, now));
    match (option.as_deref(), words.len()) {
        (None, _) => {
            (!is_down?).then_some(()).ok_or(PRIMARY_IS_DOWN)?;
            cluster.ask_by_hand(false, now);
        }
        (Some(b"FORCE"), 1) => {
            is_down?;
            cluster.ask_by_hand(true, now);
        }
        (Some(b"TAKEOVER"), 1) => {
            is_down?;
            cluster.take_over_alone(now);
        }
        _ => return Err(SYNTAX_ERROR.into()),
    }
    Ok(())
}

fn show_replicas(name: &[u8], is_v6: bool, replies: &mut Vec<u8>) -> Option<()> {
    let state = STATE.get()?.lock().ok()?;
    let cluster = &state.cluster;
    let id = find_node(cluster, name, "Unknown node").and_then(|id| {
        let is_primary = cluster.is_primary(id);
        Ok(is_primary.then_some(id).ok_or(NOT_A_PRIMARY)?)
    });
    match id {
        Ok(id) => {
            let lines = cluster
                .replicas_of(id)
                .map(|node| cluster.show(node, is_v6));
            let lines: Vec<_> = lines.collect();
            bulks(
                '*',
                lines.len(),
                lines.iter().map(|line| line.trim_end()),
                replies,
            )
        }
        Err(error) => {
            replies.extend(error.into_bytes());
            Some(())
        }
    }
}

fn count_reports(name: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    let state = STATE.get()?.lock().ok()?;
    let cluster = &state.cluster;
    let id = find_node(cluster, name, "Unknown node");
    let count = id.map(|id| cluster.count_reports(id, now() as u64));
    let reply = count.map(|count| format!(":{count}\r\n"));
    replies.extend(reply.unwrap_or_else(|error| error).into_bytes());
    Some(())
}

fn reset(cluster: &mut Cluster, words: &[Key], count: usize) -> Result<(), String> {
    let kind = words.first().map(|word| word.to_ascii_uppercase());
    let new = match (kind.as_deref(), words.len()) {
        (None | Some(b"SOFT"), 0..=1) => None,
        (Some(b"HARD"), 1) => Some(new_id()),
        _ => return Err(SYNTAX_ERROR.into()),
    };
    let is_free = cluster.my_primary().is_some() || count == 0;
    is_free.then_some(()).ok_or(HAS_KEYS)?;
    cluster.reset(new, new_id(), now() as u64);
    Ok(())
}

fn delete_all(cluster: &mut Cluster, count: usize) -> Result<(), String> {
    let is_primary = cluster.my_primary().is_none();
    is_primary.then_some(()).ok_or(FLUSHED_BY_REPLICA)?;
    (count == 0).then_some(()).ok_or(NOT_EMPTY)?;
    let slots: Vec<_> = cluster.slots_of(cluster.me).collect();
    cluster.delete_slots(slots.into_iter());
    Ok(())
}

pub fn new_id() -> Id {
    Id([(); 20].map(|()| random() as u8))
}

fn lock_and_count(slots: Range<usize>, held: &mut Locks) -> Option<Vec<usize>> {
    keys::lock(slots.clone(), held)?;
    let counts = slots.map(|slot| {
        keys::read_present(slot, held, |table| {
            table.rows.items.len() + table.leaving.len()
        })
    });
    counts.collect()
}

fn meet(cluster: &mut Cluster, words: &[Key]) -> Result<(), String> {
    let [address, port] = [0, 1].map(|at| String::from_utf8_lossy(&words[at]));
    let error = || format!("-ERR Invalid node address specified: {address}:{port}\r\n");
    let port: u16 = port.parse().or(Err(error()))?;
    let bus_port = words.get(2).map(|word| parse_number(word, 1..=65535));
    let bus_port = bus_port.unwrap_or(Some(i64::from(port.wrapping_add(BUS_DISTANCE))));
    let place = Place {
        address: address.parse().or(Err(error()))?,
        port,
        bus_port: bus_port.ok_or(error())? as u16,
    };
    cluster.meet(place, true, now() as u64);
    Ok(())
}

fn set_epoch(cluster: &mut Cluster, words: &[Key]) -> Result<(), String> {
    let epoch = parse_number(&words[0], i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let error = format!("-ERR Invalid config epoch specified: {epoch}\r\n");
    Ok(cluster.set_epoch(u64::try_from(epoch).or(Err(error))?)?)
}

fn offset_of(cluster: &Cluster, node: &Node) -> u64 {
    [node.offset, cluster.offset][usize::from(node.id == cluster.me)]
}

fn is_loading(cluster: &Cluster, node: &Node) -> bool {
    node.primary.is_some() && offset_of(cluster, node) == 0
}

fn show_slots(cluster: &Cluster, protocol: i64, is_v6: bool, replies: &mut Vec<u8>) -> Option<()> {
    let ranges = cluster.known_places().flat_map(|(id, place)| {
        let ranges = cluster.ranges_of(id).iter();
        ranges.map(move |(first, last)| (*first, *last, id, place))
    });
    let mut ranges = ranges.collect::<Vec<_>>();
    ranges.sort_by_key(|(first, ..)| *first);
    write_integer(b'*', ranges.len() as i64, replies);
    for (first, last, id, place) in ranges {
        let replicas = cluster
            .replicas_of(id)
            .filter(|node| !node.failed && !is_loading(cluster, node));
        let replicas = replicas.map(|node| (node.id, node.place));
        let nodes: Vec<_> = [(id, place)].into_iter().chain(replicas).collect();
        write_integer(b'*', nodes.len() as i64 + 2, replies);
        write_integer(b':', first as i64, replies);
        write_integer(b':', last as i64, replies);
        for (id, place) in nodes {
            replies.extend(b"*4\r\n");
            let name = cluster.name_of(id);
            let place = place.seen_as(cluster.find_seen(id), is_v6);
            match find_endpoint(place, name) {
                Some(endpoint) => bulk(endpoint.as_bytes(), replies)?,
                None => missing(protocol, replies),
            }
            write_integer(b':', place.port.into(), replies);
            bulk(id.to_string().as_bytes(), replies)?;
            show_details(place, name, protocol, replies)?;
        }
    }
    Some(())
}

pub fn map(protocol: i64, count: usize) -> String {
    let (kind, count) = [('*', count * 2), ('%', count)][usize::from(protocol == 3)];
    format!("{kind}{count}\r\n")
}

fn bulks_alone(texts: &[&str], replies: &mut Vec<u8>) -> Option<()> {
    let mut texts = texts.iter();
    texts.try_for_each(|text| bulk(text.as_bytes(), replies))
}

fn show_shards(cluster: &Cluster, protocol: i64, is_v6: bool, replies: &mut Vec<u8>) -> Option<()> {
    let shards = cluster.shards();
    write!(replies, "*{}\r\n", shards.len()).ok()?;
    for (shard, nodes) in shards {
        let ranges = nodes.iter().flat_map(|node| cluster.ranges_of(node.id));
        let ranges: Vec<_> = ranges.collect();
        replies.extend(map(protocol, 3).into_bytes());
        write!(replies, "$5\r\nslots\r\n*{}\r\n", ranges.len() * 2).ok()?;
        for (first, last) in ranges {
            write!(replies, ":{first}\r\n:{last}\r\n").ok()?;
        }
        write!(replies, "$5\r\nnodes\r\n*{}\r\n", nodes.len()).ok()?;
        for node in nodes {
            let has_name = usize::from(!node.name.is_empty());
            replies.extend(map(protocol, 7 + has_name).into_bytes());
            let place = node.place.seen_as(node.seen, is_v6);
            let (id, address) = (node.id.to_string(), place.show_address());
            let port = place.port;
            let role = ["master", "replica"][usize::from(node.primary.is_some())];
            let state = usize::from(is_loading(cluster, node)) + 2 * usize::from(node.failed);
            let health = ["online", "loading", "fail", "fail"][state];
            bulks_alone(&["id", &id], replies)?;
            write!(replies, "$4\r\nport\r\n:{port}\r\n").ok()?;
            let endpoint = find_endpoint(place, &node.name).unwrap_or_default();
            bulks_alone(&["ip", &address, "endpoint", &endpoint], replies)?;
            bulks_alone(&["hostname", &node.name][..2 * has_name], replies)?;
            bulks_alone(&["role", role], replies)?;
            let offset = offset_of(cluster, node);
            write!(replies, "$18\r\nreplication-offset\r\n:{offset}\r\n").ok()?;
            bulks_alone(&["health", health], replies)?;
        }
        bulks_alone(&["id", &shard.to_string()], replies)?;
    }
    Some(())
}

fn show_links(links: &[ShownLink], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    write_integer(b'*', links.len() as i64, replies);
    for link in links {
        replies.extend(map(protocol, 6).into_bytes());
        bulks_alone(&["direction", link.direction], replies)?;
        bulks_alone(&["node", &link.node.to_string(), "create-time"], replies)?;
        write_integer(b':', link.created as i64, replies);
        bulks_alone(&["events", link.events, "send-buffer-allocated"], replies)?;
        write_integer(b':', link.allocated as i64, replies);
        bulks_alone(&["send-buffer-used"], replies)?;
        write_integer(b':', link.used as i64, replies);
    }
    Some(())
}

fn show(subcommand: &[u8], protocol: i64, is_v6: bool, replies: &mut Vec<u8>) -> Option<()> {
    if subcommand == b"INFO" {
        return show_text(&describe()?, protocol, replies);
    }
    let state = STATE.get()?.lock().ok()?;
    let cluster = &state.cluster;
    match subcommand {
        b"LINKS" => show_links(&state.shown_links(), protocol, replies),
        b"MYID" => bulk(cluster.me.to_string().as_bytes(), replies),
        b"MYSHARDID" => {
            let me = cluster.nodes.get(&cluster.me)?;
            bulk(me.shard.to_string().as_bytes(), replies)
        }
        b"NODES" => show_text(
            &cluster.show_nodes(is_v6, |place| state.is_linked(place)),
            protocol,
            replies,
        ),
        b"SLOTS" => show_slots(cluster, protocol, is_v6, replies),
        _ => show_shards(cluster, protocol, is_v6, replies),
    }
}

pub fn read_slot(text: &[u8], error: &'static str) -> Outcome<usize> {
    let slot = parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let slot = usize::try_from(slot).ok();
    slot.filter(|slot| *slot < SLOTS).ok_or(error)
}

fn read_slot_and_count(slot: &[u8], count: &[u8]) -> Outcome<(usize, usize)> {
    let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let slot = read_slot(slot, BAD_SLOT_OR_COUNT)?;
    let count = usize::try_from(count).or(Err(BAD_SLOT_OR_COUNT))?;
    Ok((slot, count))
}

pub fn run(
    subcommand: &[u8],
    words: &[Key],
    protocol: i64,
    is_v6: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (subcommand, words, is_on()) {
        (
            b"ADDSLOTS" | b"ADDSLOTSRANGE" | b"BUMPEPOCH" | b"DELSLOTS" | b"DELSLOTSRANGE"
            | b"FAILOVER" | b"FLUSHSLOTS" | b"FORGET" | b"MEET" | b"REPLICATE" | b"RESET"
            | b"SET-CONFIG-EPOCH" | b"SETSLOT",
            _,
            true,
        ) => {
            let slots = match subcommand {
                b"RESET" | b"FLUSHSLOTS" | b"REPLICATE" => 0..SLOTS,
                b"SETSLOT" => read_slot(&words[0], "").map_or(0..0, |slot| slot..slot + 1),
                _ => 0..0,
            };
            let count = lock_and_count(slots, held)?.iter().sum();
            let mut reply = "+OK\r\n".to_string();
            let mut is_emptied = subcommand == b"RESET";
            change(held, |cluster| {
                is_emptied |= subcommand == b"REPLICATE"
                    && leaves_primary(words)
                    && cluster.my_primary().is_some();
                let done = match subcommand {
                    b"BUMPEPOCH" => {
                        let (is_raised, epoch) = cluster.raise_epoch()?;
                        let word = ["STILL", "BUMPED"][usize::from(is_raised)];
                        reply = format!("+{word} {epoch}\r\n");
                        Ok(())
                    }
                    b"FAILOVER" => fail_over(cluster, words),
                    b"REPLICATE" => replicate(cluster, words, count),
                    b"FLUSHSLOTS" => delete_all(cluster, count),
                    b"FORGET" => forget(cluster, &words[0]),
                    b"MEET" => meet(cluster, words),
                    b"RESET" => reset(cluster, words, count),
                    b"SET-CONFIG-EPOCH" => set_epoch(cluster, words),
                    b"SETSLOT" => set_slot(cluster, words, count),
                    _ => change_owners(cluster, subcommand, words),
                };
                reply = done.err().unwrap_or(mem::take(&mut reply));
                let mut letters = cluster.tell_all();
                letters.extend(cluster.ask(now() as u64));
                Some(letters)
            })?;
            if is_emptied && reply == "+OK\r\n" {
                keys::remove_all(b"FLUSHALL", &[], held, &mut Vec::new())?;
            }
            replies.extend(reply.into_bytes());
        }
        (
            b"INFO" | b"LINKS" | b"MYID" | b"MYSHARDID" | b"NODES" | b"SHARDS" | b"SLOTS",
            _,
            true,
        ) => show(subcommand, protocol, is_v6, replies)?,
        (b"GETSLOTMIGRATIONS", _, true) => slot_moves::show(protocol, replies)?,
        (b"MIGRATESLOTS", _, true) => slot_moves::start(words, replies),
        (b"SYNCSLOTS", [_, ..], true) => slot_moves::receive(words, held, replies)?,
        (b"SAVECONFIG", _, true) => save_file(replies)?,
        (b"REPLICAS" | b"SLAVES", [name], true) => show_replicas(name, is_v6, replies)?,
        (b"COUNT-FAILURE-REPORTS", [name], true) => count_reports(name, replies)?,
        (b"COUNTKEYSINSLOT", [slot], true) => match read_slot(slot, BAD_SLOT) {
            Ok(slot) => {
                let count = keys::read_present(slot, held, |table| table.rows.items.len())?;
                write!(replies, ":{count}\r\n").ok()?;
            }
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"GETKEYSINSLOT", [slot, count], true) => match read_slot_and_count(slot, count) {
            Ok((slot, count)) => keys::read_present(slot, held, |table| {
                let items = &table.rows.items;
                let count = count.min(items.len());
                let keys = items.iter().take(count).map(|item| item.key());
                bulks('*', count, keys, replies)
            })??,
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"CANCELSLOTMIGRATIONS", _, true) => replies.extend(slot_moves::cancel().as_bytes()),
        (_, _, is_on) => replies.extend([DISABLED, NOT_YET][usize::from(is_on)].as_bytes()),
    }
    Some(())
}
