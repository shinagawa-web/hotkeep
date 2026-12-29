use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::mem;
use std::net::{IpAddr, Ipv6Addr};
use std::ops::Range;
use std::path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::time::{sleep, timeout};

use crate::cluster_state::{Cluster, Id, Letter, Message, Open, Place, ranges};
use crate::commands::TAKE_NO_KEYS;
use crate::measures::hold;
use crate::slots::{SLOTS, find_slot};
use crate::{
    Key, Locks, NOT_A_NUMBER, Outcome, PASSWORD, SYNTAX_ERROR, blocking, bulk, bulks, channels,
    hash_key, keys, lock_shard, now, parse_number, random, show_text,
};

pub const MESSAGE: &[u8] = b"HOTKEEPMESSAGE";

pub const DISABLED: &str = "-ERR This instance has cluster support disabled\r\n";
const NOT_YET: &str = "-ERR This CLUSTER subcommand is not supported yet\r\n";
const TWO_SLOTS: &str = "-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served\r\n";
const DOWN: &str = "-CLUSTERDOWN The cluster is down\r\n";
const BAD_SLOT: &str = "-ERR Invalid slot\r\n";
const BAD_SLOT_OR_COUNT: &str = "-ERR Invalid slot or number of keys\r\n";
pub const NOT_A_SLOT: &str = "-ERR Invalid or out of range slot\r\n";
const HALF_ADDED: &str = "-ERR wrong number of arguments for 'cluster|addslotsrange' command\r\n";
const HALF_DELETED: &str = "-ERR wrong number of arguments for 'cluster|delslotsrange' command\r\n";
const TRY_AGAIN: &str = "-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
const TO_MYSELF: &str = "-ERR Target node is myself\r\n";
const FORGET_MYSELF: &str = "-ERR I tried hard but I can't forget myself...\r\n";
const HAS_KEYS: &str = "-ERR CLUSTER RESET can't be called with master nodes containing keys\r\n";
const NOT_EMPTY: &str = "-ERR DB must be empty to perform CLUSTER FLUSHSLOTS.\r\n";
const BAD_ACTION: &str = "-ERR Invalid CLUSTER SETSLOT action or number of arguments. \
    Try CLUSTER HELP\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);
static OWNERS: [AtomicU8; SLOTS] = [const { AtomicU8::new(NOBODY) }; SLOTS];
static STATE: OnceLock<Mutex<State>> = OnceLock::new();

const NOBODY: u8 = 0;
const STOPPED: u8 = 1;
const HERE: u8 = 2;
const ELSEWHERE: u8 = 3;
const GIVING: u8 = 4;
const TAKING: u8 = 5;
const BUS_DISTANCE: u16 = 10_000;
const LONGEST_BEAT: u64 = 100;
const LINK_LIMIT: Duration = Duration::from_secs(1);
const LINK_REST: Duration = Duration::from_secs(60);
const LINK_QUEUE: usize = 10_000;

pub struct Settings {
    pub bus_port: Option<u16>,
    pub file: String,
    pub timeout: u64,
    pub needs_all_slots: bool,
}

struct State {
    cluster: Cluster,
    file: String,
    saved: Vec<u8>,
    states: Vec<u8>,
    links: BTreeMap<(IpAddr, u16), Sender<Arc<Vec<u8>>>>,
    runtime: Handle,
}

impl State {
    fn save(&mut self) -> Option<()> {
        let bytes = self.cluster.save();
        if bytes != self.saved {
            write_file(&self.file, &bytes).ok()?;
            self.saved = bytes;
        }
        self.states = self.find_states();
        Some(())
    }

    fn find_states(&self) -> Vec<u8> {
        let is_stopped = usize::from(!self.cluster.is_ok());
        let owners = self.cluster.owners.iter().enumerate();
        let states = owners.map(|(slot, owner)| {
            let is_here = usize::from(*owner == Some(self.cluster.me));
            let is_open = usize::from(self.cluster.open.contains_key(&(slot as u16)));
            let state = [[ELSEWHERE, TAKING], [HERE, GIVING]][is_here][is_open];
            [state, STOPPED][is_stopped] * u8::from(owner.is_some())
        });
        states.collect()
    }

    fn answers(&self) -> bool {
        let mut states = OWNERS.iter().zip(&self.states);
        let is_changing =
            states.any(|(now, next)| now.load(Relaxed).min(HERE) != (*next).min(HERE));
        self.cluster.is_ok() != is_changing
    }

    fn deliver(&mut self, letters: Vec<Letter>) -> Option<()> {
        for letter in letters {
            self.send(letter.place, Arc::new(build(&[MESSAGE, &letter.bytes])?));
        }
        Some(())
    }

    fn send(&mut self, place: Place, bytes: Arc<Vec<u8>>) {
        self.links.retain(|_, link| !link.is_closed());
        let address = (place.address, place.port);
        let link = self.links.entry(address).or_insert_with(|| {
            let (link, queue) = channel(LINK_QUEUE);
            self.runtime.spawn(carry(address, queue));
            link
        });
        let _ = link.try_send(bytes);
    }
}

fn build(words: &[&[u8]]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    bulks('*', words.len(), words.iter(), &mut bytes)?;
    Some(bytes)
}

async fn carry(address: (IpAddr, u16), mut queue: Receiver<Arc<Vec<u8>>>) {
    let mut stream = None;
    while let Ok(Some(bytes)) = timeout(LINK_REST, queue.recv()).await {
        let sent = timeout(LINK_LIMIT, write(address, stream.take(), &bytes)).await;
        stream = sent.ok().and_then(Result::ok);
    }
}

async fn write(
    address: (IpAddr, u16),
    stream: Option<TcpStream>,
    bytes: &[u8],
) -> io::Result<TcpStream> {
    let mut stream = match stream {
        Some(stream) => stream,
        None => {
            let mut stream = TcpStream::connect(address).await?;
            stream.set_nodelay(true)?;
            let password = hold(&PASSWORD).clone();
            let login = build(&[b"AUTH", &password]);
            let login = login.filter(|_| !password.is_empty());
            stream.write_all(&login.unwrap_or_default()).await?;
            stream
        }
    };
    stream.write_all(bytes).await?;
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
        write_file(&file, &Message::new(new_id(), place).write())?;
    }
    let saved = fs::read(&file)?;
    let time = now() as u64;
    let cluster = Cluster::load(&saved, settings.timeout, settings.needs_all_slots, time);
    let mut cluster = cluster.ok_or("the file of the cluster cannot be read")?;
    let me = cluster.nodes.get_mut(&cluster.me);
    me.ok_or("the file of the cluster has no server")?.place = place;
    let mut state = State {
        cluster,
        file,
        saved,
        states: Vec::new(),
        links: BTreeMap::new(),
        runtime: runtime.handle().clone(),
    };
    let written = state.save();
    written.ok_or("cannot write the file of the cluster")?;
    for (slot, state) in OWNERS.iter().zip(&state.states) {
        slot.store(*state, Relaxed);
    }
    STATE.get_or_init(|| Mutex::new(state));
    IS_ON.store(true, Relaxed);
    let pause = Duration::from_millis((settings.timeout / 10).clamp(1, LONGEST_BEAT));
    runtime.spawn(beat(pause));
    Ok(runtime)
}

async fn beat(pause: Duration) {
    loop {
        change(&mut Locks::new(0), |cluster| {
            Some(cluster.tick(now() as u64))
        });
        sleep(pause).await;
    }
}

fn change(held: &mut Locks, work: impl FnOnce(&mut Cluster) -> Option<Vec<Letter>>) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    let letters = work(&mut state.cluster)?;
    state.save()?;
    let states = OWNERS.iter().zip(&state.states).enumerate();
    let changed = states.filter(|(_, (before, after))| before.load(Relaxed) != **after);
    let changed = changed.map(|(slot, _)| slot);
    let (first, rest): (Vec<_>, Vec<_>) = changed.partition(|slot| held.tables.contains_key(slot));
    drop(state);
    for slot in first {
        change_slot(slot, held)?;
    }
    held.let_go();
    for slot in rest {
        change_slot(slot, &mut Locks::new(0))?;
    }
    STATE.get()?.lock().ok()?.deliver(letters)
}

fn change_slot(slot: usize, held: &mut Locks) -> Option<()> {
    keys::lock([slot].into_iter(), held)?;
    let state = *STATE.get()?.lock().ok()?.states.get(slot)?;
    OWNERS[slot].store(state, Relaxed);
    if state == ELSEWHERE || state == NOBODY {
        blocking::send_away(slot, &refuse(slot, state), held)?;
    }
    Some(())
}

pub fn receive(words: &[Key], stream: &TcpStream) -> Option<()> {
    match words {
        [bytes] => {
            let message = Message::read(&mut &**bytes)?;
            let here = stream.local_addr().ok()?.ip().to_canonical();
            let there = stream.peer_addr().ok()?.ip().to_canonical();
            change(&mut Locks::new(0), |cluster| {
                cluster.receive(message, [here, there], now() as u64)
            });
        }
        words => {
            let (channel, text) = (words.first()?, words.get(1)?);
            channels::publish(channel, text, &mut Vec::new())?;
        }
    }
    Some(())
}

pub fn publish(channel: &[u8], text: &[u8]) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    let bytes = Arc::new(build(&[MESSAGE, channel, text])?);
    for place in state.cluster.others() {
        state.send(place, bytes.clone());
    }
    Some(())
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn is_here(slot: usize) -> bool {
    [HERE, GIVING].contains(&OWNERS[slot].load(Relaxed))
}

fn point_to(slot: usize, state: u8) -> Option<String> {
    let held = STATE.get()?.lock().ok()?;
    let cluster = &held.cluster;
    let (word, id) = match state {
        ELSEWHERE | TAKING => ("MOVED", cluster.owners[slot]?),
        GIVING => ("ASK", cluster.open.get(&(slot as u16))?.other),
        _ => return None,
    };
    let place = cluster.nodes.get(&id)?.place;
    let address = place.show_address();
    Some(format!("-{word} {slot} {address}:{}\r\n", place.port))
}

fn refuse(slot: usize, state: u8) -> String {
    let refused = [NOT_SERVED, DOWN][usize::from(state == STOPPED)];
    point_to(slot, state).unwrap_or(refused.into())
}

pub fn check_keys(
    name: &[u8],
    keys: &[&Key],
    is_asking: bool,
    held: &mut Locks,
) -> Option<Result<(), String>> {
    let mut slots = keys.iter().map(|key| find_slot(key));
    let Some(slot) = slots.next() else {
        return Some(Ok(()));
    };
    if slots.any(|other| other != slot) {
        return Some(Err(TWO_SLOTS.into()));
    }
    keys::lock([slot].into_iter(), held)?;
    let state = OWNERS[slot].load(Relaxed);
    if state == HERE {
        return Some(Ok(()));
    }
    let table = lock_shard((slot as u64) << 32, held)?;
    let is_missing = |key: &&&Key| table.get(hash_key(key), key).is_none();
    let missing = keys.iter().filter(is_missing);
    let missing = missing.filter(|key| !table.leaving.contains(**key)).count();
    let missing = missing * usize::from(name != b"MIGRATE" && !TAKE_NO_KEYS.contains(&name));
    let is_open = state == GIVING || state == TAKING && is_asking;
    let is_answered = missing == 0 || state == TAKING && keys.len() == 1;
    let is_mixed = state == TAKING || missing < keys.len();
    Some(match (is_open, is_answered, is_mixed) {
        (true, true, _) => Ok(()),
        (true, _, true) => Err(TRY_AGAIN.into()),
        _ => Err(refuse(slot, state)),
    })
}

fn change_owners(cluster: &mut Cluster, subcommand: &[u8], words: &[Key]) -> Result<(), String> {
    let step = 1 + usize::from(subcommand.ends_with(b"RANGE"));
    let half = [HALF_ADDED, HALF_DELETED][usize::from(subcommand.starts_with(b"DEL"))];
    let is_whole = words.len().is_multiple_of(step);
    is_whole.then_some(()).ok_or(half)?;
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
    let mut ids = cluster.nodes.keys();
    let id = ids.find(|id| id.to_string().as_bytes() == name);
    let name = String::from_utf8_lossy(name);
    id.copied().ok_or(format!("-ERR {start} {name}\r\n"))
}

fn set_slot(cluster: &mut Cluster, words: &[Key], count: usize) -> Result<(), String> {
    let slot = read_slot(&words[0], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
    let is_mine = cluster.owners[slot] == Some(cluster.me);
    let action = words[1].to_ascii_uppercase();
    match (&*action, &words[2..]) {
        (b"STABLE", []) => {
            cluster.open.remove(&(slot as u16));
        }
        (b"NODE", [name]) => {
            let id = find_node(cluster, name, "Unknown node")?;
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
            let other = find_node(cluster, name, "I don't know about node")?;
            (other != cluster.me).then_some(()).ok_or(TO_MYSELF)?;
            cluster.open.insert(slot as u16, Open { other, is_taken });
        }
        _ => return Err(BAD_ACTION.into()),
    }
    Ok(())
}

fn forget(cluster: &mut Cluster, name: &[u8]) -> Result<(), String> {
    let id = find_node(cluster, name, "Unknown node")?;
    (id != cluster.me).then_some(()).ok_or(FORGET_MYSELF)?;
    cluster.forget(id, now() as u64);
    Ok(())
}

fn reset(cluster: &mut Cluster, words: &[Key], count: usize) -> Result<(), String> {
    let kind = words.first().map(|word| word.to_ascii_uppercase());
    let new = match (kind.as_deref(), words.len()) {
        (None | Some(b"SOFT"), 0..=1) => None,
        (Some(b"HARD"), 1) => Some(new_id()),
        _ => return Err(SYNTAX_ERROR.into()),
    };
    (count == 0).then_some(()).ok_or(HAS_KEYS)?;
    cluster.reset(new);
    Ok(())
}

fn delete_all(cluster: &mut Cluster, count: usize) -> Result<(), String> {
    (count == 0).then_some(()).ok_or(NOT_EMPTY)?;
    let slots: Vec<_> = cluster.slots_of(cluster.me).collect();
    cluster.delete_slots(slots.into_iter());
    Ok(())
}

fn new_id() -> Id {
    Id([(); 20].map(|()| random() as u8))
}

fn lock_and_count(slots: Range<usize>, held: &mut Locks) -> Option<usize> {
    keys::lock(slots.clone(), held)?;
    let mut count = 0;
    for slot in slots {
        count += keys::read_present(slot, held, |table| {
            table.rows.items.len() + table.leaving.len()
        })?;
    }
    Some(count)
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
    cluster.meet(place, now() as u64);
    Ok(())
}

fn set_epoch(cluster: &mut Cluster, words: &[Key]) -> Result<(), String> {
    let epoch = parse_number(&words[0], i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let error = format!("-ERR Invalid config epoch specified: {epoch}\r\n");
    Ok(cluster.set_epoch(u64::try_from(epoch).or(Err(error))?)?)
}

fn show_slots(cluster: &Cluster, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let owners = cluster.nodes.values();
    let ranges = owners.flat_map(|node| {
        let ranges = ranges(cluster.slots_of(node.id)).into_iter();
        ranges.map(move |(first, last)| (first, last, node))
    });
    let mut ranges = ranges.collect::<Vec<_>>();
    ranges.sort_by_key(|(first, ..)| *first);
    write!(replies, "*{}\r\n", ranges.len()).ok()?;
    for (first, last, node) in ranges {
        write!(replies, "*3\r\n:{first}\r\n:{last}\r\n*4\r\n").ok()?;
        bulk(node.place.show_address().as_bytes(), replies)?;
        write!(replies, ":{}\r\n", node.place.port).ok()?;
        bulk(node.id.to_string().as_bytes(), replies)?;
        replies.extend(map(protocol, 0).into_bytes());
    }
    Some(())
}

pub fn map(protocol: i64, count: usize) -> String {
    let starts = [format!("*{}\r\n", count * 2), format!("%{count}\r\n")];
    starts[usize::from(protocol == 3)].clone()
}

fn show_shards(cluster: &Cluster, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    write!(replies, "*{}\r\n", cluster.nodes.len()).ok()?;
    for node in cluster.nodes.values() {
        let ranges = ranges(cluster.slots_of(node.id));
        replies.extend(map(protocol, 2).into_bytes());
        write!(replies, "$5\r\nslots\r\n*{}\r\n", ranges.len() * 2).ok()?;
        for (first, last) in ranges {
            write!(replies, ":{first}\r\n:{last}\r\n").ok()?;
        }
        replies.extend(b"$5\r\nnodes\r\n*1\r\n");
        replies.extend(map(protocol, 7).into_bytes());
        let (id, address) = (node.id.to_string(), node.place.show_address());
        let health = ["online", "fail"][usize::from(node.failed)];
        for text in ["id", &id, "ip", &address, "endpoint", &address] {
            bulk(text.as_bytes(), replies)?;
        }
        for text in ["role", "master", "health", health] {
            bulk(text.as_bytes(), replies)?;
        }
        let port = node.place.port;
        write!(replies, "$4\r\nport\r\n:{port}\r\n").ok()?;
        replies.extend(b"$18\r\nreplication-offset\r\n:0\r\n");
    }
    Some(())
}

fn show(subcommand: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let state = STATE.get()?.lock().ok()?;
    let cluster = &state.cluster;
    match subcommand {
        b"INFO" => show_text(
            &cluster.show_information(state.answers()),
            protocol,
            replies,
        ),
        b"MYID" => bulk(cluster.me.to_string().as_bytes(), replies),
        b"NODES" => show_text(&cluster.show_nodes(), protocol, replies),
        b"SLOTS" => show_slots(cluster, protocol, replies),
        _ => show_shards(cluster, protocol, replies),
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
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (subcommand, words, is_on()) {
        (
            b"ADDSLOTS" | b"ADDSLOTSRANGE" | b"BUMPEPOCH" | b"DELSLOTS" | b"DELSLOTSRANGE"
            | b"FLUSHSLOTS" | b"FORGET" | b"MEET" | b"RESET" | b"SET-CONFIG-EPOCH" | b"SETSLOT",
            _,
            true,
        ) => {
            let slots = match subcommand {
                b"RESET" | b"FLUSHSLOTS" => 0..SLOTS,
                b"SETSLOT" => read_slot(&words[0], "").map_or(0..0, |slot| slot..slot + 1),
                _ => 0..0,
            };
            let count = lock_and_count(slots, held)?;
            let mut reply = "+OK\r\n".to_string();
            change(held, |cluster| {
                let done = match subcommand {
                    b"BUMPEPOCH" => {
                        let (is_raised, epoch) = cluster.raise_epoch()?;
                        let word = ["STILL", "BUMPED"][usize::from(is_raised)];
                        reply = format!("+{word} {epoch}\r\n");
                        Ok(())
                    }
                    b"FLUSHSLOTS" => delete_all(cluster, count),
                    b"FORGET" => forget(cluster, &words[0]),
                    b"MEET" => meet(cluster, words),
                    b"RESET" => reset(cluster, words, count),
                    b"SET-CONFIG-EPOCH" => set_epoch(cluster, words),
                    b"SETSLOT" => set_slot(cluster, words, count),
                    _ => change_owners(cluster, subcommand, words),
                };
                reply = done.err().unwrap_or(mem::take(&mut reply));
                Some(cluster.tell_all())
            })?;
            replies.extend(reply.into_bytes());
        }
        (b"INFO" | b"MYID" | b"NODES" | b"SHARDS" | b"SLOTS", _, true) => {
            show(subcommand, protocol, replies)?
        }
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
                let keys = items.iter().take(count).map(|item| &item.key);
                bulks('*', count, keys, replies)
            })??,
            Err(error) => replies.extend(error.as_bytes()),
        },
        (_, _, is_on) => replies.extend([DISABLED, NOT_YET][usize::from(is_on)].as_bytes()),
    }
    Some(())
}
