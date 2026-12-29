use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::time::{sleep, timeout};

use crate::cluster_state::{Cluster, Id, Letter, Message, Place, ranges};
use crate::measures::hold;
use crate::slots::SLOTS;
use crate::{
    Key, Locks, NOT_A_NUMBER, Outcome, PASSWORD, bulk, bulks, channels, keys, now, parse_number,
    random, show_text,
};

pub const MESSAGE: &[u8] = b"HOTKEEPMESSAGE";

pub const DISABLED: &str = "-ERR This instance has cluster support disabled\r\n";
const NOT_YET: &str = "-ERR This CLUSTER subcommand is not supported yet\r\n";
const TWO_SLOTS: &str = "-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served\r\n";
const DOWN: &str = "-CLUSTERDOWN The cluster is down\r\n";
const BAD_SLOT: &str = "-ERR Invalid slot\r\n";
const BAD_SLOT_OR_COUNT: &str = "-ERR Invalid slot or number of keys\r\n";
const NOT_A_SLOT: &str = "-ERR Invalid or out of range slot\r\n";
const HALF_RANGE: &str = "-ERR wrong number of arguments for 'cluster|addslotsrange' command\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);
static OWNERS: [AtomicU8; SLOTS] = [const { AtomicU8::new(NOBODY) }; SLOTS];
static STATE: OnceLock<Mutex<State>> = OnceLock::new();

const NOBODY: u8 = 0;
const STOPPED: u8 = 1;
const HERE: u8 = 2;
const ELSEWHERE: u8 = 3;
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
    links: BTreeMap<(IpAddr, u16), Sender<Arc<Vec<u8>>>>,
    runtime: Handle,
}

impl State {
    fn settle(&mut self, letters: Vec<Letter>) -> Option<()> {
        let bytes = self.cluster.save();
        if bytes != self.saved {
            write_file(&self.file, &bytes).ok()?;
            self.saved = bytes;
        }
        let is_stopped = usize::from(!self.cluster.is_ok());
        for (slot, owner) in OWNERS.iter().zip(&self.cluster.owners) {
            let is_here = usize::from(*owner == Some(self.cluster.me));
            let state = [[ELSEWHERE, HERE][is_here], STOPPED][is_stopped];
            slot.store(state * u8::from(owner.is_some()), Relaxed);
        }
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
        let id = [(); 20].map(|()| random() as u8);
        write_file(&file, &Message::new(Id(id), place).write())?;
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
        links: BTreeMap::new(),
        runtime: runtime.handle().clone(),
    };
    let written = state.settle(Vec::new());
    written.ok_or("cannot write the file of the cluster")?;
    STATE.get_or_init(|| Mutex::new(state));
    IS_ON.store(true, Relaxed);
    let pause = Duration::from_millis((settings.timeout / 10).clamp(1, LONGEST_BEAT));
    runtime.spawn(beat(pause));
    Ok(runtime)
}

async fn beat(pause: Duration) {
    loop {
        change(|cluster| Some(cluster.tick(now() as u64)));
        sleep(pause).await;
    }
}

fn change(work: impl FnOnce(&mut Cluster) -> Option<Vec<Letter>>) -> Option<()> {
    let mut state = STATE.get()?.lock().ok()?;
    let letters = work(&mut state.cluster)?;
    state.settle(letters)
}

pub fn receive(words: &[Key], stream: &TcpStream) -> Option<()> {
    match words {
        [bytes] => {
            let message = Message::read(&mut &**bytes)?;
            let here = stream.local_addr().ok()?.ip().to_canonical();
            let there = stream.peer_addr().ok()?.ip().to_canonical();
            change(|cluster| cluster.receive(message, [here, there], now() as u64));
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

fn moved(slot: usize, state: u8) -> Option<String> {
    (state == ELSEWHERE).then_some(())?;
    let state = STATE.get()?.lock().ok()?;
    let place = state.cluster.nodes.get(&state.cluster.owners[slot]?)?.place;
    let address = place.show_address();
    Some(format!("-MOVED {slot} {address}:{}\r\n", place.port))
}

pub fn check_slots(mut slots: impl Iterator<Item = usize>) -> Result<Option<usize>, String> {
    let Some(slot) = slots.next() else {
        return Ok(None);
    };
    if slots.any(|other| other != slot) {
        return Err(TWO_SLOTS.into());
    }
    match OWNERS[slot].load(Relaxed) {
        HERE => Ok(Some(slot)),
        state => {
            let refused = [NOT_SERVED, DOWN][usize::from(state == STOPPED)];
            Err(moved(slot, state).unwrap_or(refused.into()))
        }
    }
}

fn add_slots(cluster: &mut Cluster, words: &[Key], step: usize) -> Result<(), String> {
    let is_whole = words.len().is_multiple_of(step);
    is_whole.then_some(()).ok_or(HALF_RANGE)?;
    let mut added = BTreeSet::new();
    for range in words.chunks(step) {
        let first = read_slot(&range[0], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let last = read_slot(&range[step - 1], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let error =
            format!("-ERR start slot number {first} is greater than end slot number {last}\r\n");
        (first <= last).then_some(()).ok_or(error)?;
        for slot in first..=last {
            let busy = format!("-ERR Slot {slot} is already busy\r\n");
            let is_free = cluster.owners.get(slot) == Some(&None);
            is_free.then_some(()).ok_or(busy)?;
            let twice = format!("-ERR Slot {slot} specified multiple times\r\n");
            added.insert(slot).then_some(()).ok_or(twice)?;
        }
    }
    for slot in added {
        cluster.owners[slot] = Some(cluster.me);
    }
    Ok(())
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

fn map(protocol: i64, count: usize) -> String {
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
        b"INFO" => show_text(&cluster.show_information(), protocol, replies),
        b"MYID" => bulk(cluster.me.to_string().as_bytes(), replies),
        b"NODES" => show_text(&cluster.show_nodes(), protocol, replies),
        b"SLOTS" => show_slots(cluster, protocol, replies),
        _ => show_shards(cluster, protocol, replies),
    }
}

fn read_slot(text: &[u8], error: &'static str) -> Outcome<usize> {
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
        (b"ADDSLOTS" | b"ADDSLOTSRANGE" | b"MEET" | b"SET-CONFIG-EPOCH", _, true) => {
            let mut error = None;
            change(|cluster| {
                let done = match subcommand {
                    b"ADDSLOTS" | b"ADDSLOTSRANGE" => {
                        let step = 1 + usize::from(subcommand == b"ADDSLOTSRANGE");
                        add_slots(cluster, words, step)
                    }
                    b"MEET" => meet(cluster, words),
                    _ => set_epoch(cluster, words),
                };
                error = done.err();
                Some(cluster.tell_all())
            })?;
            replies.extend(error.unwrap_or("+OK\r\n".into()).into_bytes());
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
