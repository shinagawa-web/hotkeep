use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use libc::{RLIMIT_NOFILE, getrlimit, rlimit, setrlimit};
use tokio::io::{AsyncWriteExt, copy, sink};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::clients::Client;
use crate::counts::{self, REJECTED, REJECTED_PREFERRED, TOO_LONG};
use crate::measures::{
    BACKLOG_SIZE, CLIENT_MEMORY, LONGEST_TEXT, MOST_CLIENTS, MOST_UNREAD, RESERVED, SETTINGS,
    Setting, hold,
};
use crate::{
    MEMORY_LIMIT, Outcome, cluster, is_same, listening, mode, parse_number, read_memory_limit,
    start,
};

const OWN_FILES: i64 = 32;
const TOO_MANY: &str = "-ERR max number of clients reached\r\n";
const TOO_MANY_WITH_LINKS: &str = "-ERR max number of clients + cluster connections reached\r\n";
const LINK: &[u8] = b"$14\r\nHOTKEEP";
const LINK_START: usize = 128;
const LOOK_LIMIT: Duration = Duration::from_millis(100);
const WRONG_SUBNET: &str = "Invalid IP address or CIDR subnet in priority-subnets";

const LEAST_CLIENT_MEMORY: usize = 128 << 10;
const WRONG_MEMORY: &str = "argument must be a memory or percent value";
const TOO_MANY_PERCENT: &str = "percentage argument must be less or equal to 100";

pub const OUTPUT: &str = "client-output-buffer-limit";
pub const NORMAL: usize = 0;
pub const OF_REPLICA: usize = 1;
pub const LISTENING: usize = 2;
const CLASSES: [&str; 3] = ["normal", "slave", "pubsub"];
const GUARD: u64 = 32 << 20;
const WRONG_COUNT: &str = "Wrong number of arguments in buffer limit configuration.";
const WRONG_CLASS: &str = "Invalid client class specified in buffer limit configuration.";
const WRONG_SIZE: &str =
    "Error in hard, soft or soft_seconds setting in buffer limit configuration.";

static OUTPUTS: [[AtomicU64; 3]; 3] = [
    [const { AtomicU64::new(0) }; 3],
    [
        AtomicU64::new(256 << 20),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ],
    [
        AtomicU64::new(32 << 20),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ],
];
static IS_CHOSEN: AtomicBool = AtomicBool::new(false);

type Output = [Option<[u64; 3]>; 3];

static LOOKS: Semaphore = Semaphore::const_new(16);
static PREFERRED: Mutex<Preferred> = Mutex::new(Preferred {
    text: String::new(),
    subnets: Vec::new(),
});

#[derive(Clone, Copy)]
struct Subnet {
    start: (u128, bool),
    mask: u128,
}

pub struct Preferred {
    text: String,
    subnets: Vec<Subnet>,
}

fn number(address: IpAddr) -> (u128, bool) {
    match address.to_canonical() {
        IpAddr::V4(address) => (u128::from(address.to_bits()) << 96, true),
        IpAddr::V6(address) => (address.to_bits(), false),
    }
}

fn read_subnet(text: &str) -> Option<Subnet> {
    let (address, length) = text.split_once('/').unzip();
    let address: IpAddr = address.unwrap_or(text).parse().ok()?;
    let most = [128, 32][usize::from(address.is_ipv4())];
    let length = length.map_or(Ok(most), str::parse::<u32>).ok()?;
    let (start, is_short) = number(address);
    let hidden = [0, 96][usize::from(is_short && address.is_ipv6())];
    let fixed = length.saturating_sub(hidden);
    let mask = !u128::MAX.checked_shr(fixed).unwrap_or(0);
    (length <= most).then_some(Subnet {
        start: (start & mask, is_short),
        mask,
    })
}

pub fn read_preferred(text: &[u8]) -> Outcome<Preferred> {
    let text = str::from_utf8(text).or(Err(WRONG_SUBNET))?;
    let parts = text.split([' ', '\t', ',']);
    let parts = parts.filter(|part| !part.is_empty());
    let subnets: Option<_> = parts.map(read_subnet).collect();
    Ok(Preferred {
        text: text.into(),
        subnets: subnets.ok_or(WRONG_SUBNET)?,
    })
}

pub fn prefer(preferred: Preferred) {
    *hold(&PREFERRED) = preferred;
}

pub fn show_preferred() -> String {
    hold(&PREFERRED).text.clone()
}

pub fn is_preferred(address: IpAddr) -> bool {
    let (address, is_short) = number(address);
    let is_in = |subnet: &Subnet| (address & subnet.mask, is_short) == subnet.start;
    hold(&PREFERRED).subnets.iter().any(is_in)
}

pub fn has_place(all: usize, preferred: usize, is_preferred: bool) -> bool {
    let most = most_clients();
    let reserved = SETTINGS[RESERVED].get() as usize;
    let is_open = is_preferred || reserved == 0 || hold(&PREFERRED).subnets.is_empty();
    all < most && (is_open || all - preferred < most.saturating_sub(reserved))
}

pub fn most_clients() -> usize {
    SETTINGS[MOST_CLIENTS].get() as usize
}

pub fn longest_text() -> i64 {
    SETTINGS[LONGEST_TEXT].get()
}

pub fn last_bit() -> i64 {
    ((longest_text() as u64).min(1 << 60) * 8 - 1) as i64
}

pub fn most_unread(queued: Option<usize>) -> usize {
    let most = SETTINGS[MOST_UNREAD].get() as usize;
    queued.map_or(usize::MAX - 1, |queued| most.saturating_sub(queued))
}

fn read_output_limit(words: &[&str; 4]) -> Option<[u64; 3]> {
    let [_, hard, soft, seconds] = words;
    let seconds = parse_number(seconds.as_bytes(), 0..=i32::MAX.into())?;
    let [hard, soft] = [hard, soft].map(|size| read_memory_limit(size));
    Some([hard? as u64, soft? as u64, seconds as u64])
}

pub fn read_output(text: &[u8]) -> Outcome<Output> {
    let text = String::from_utf8_lossy(text).to_lowercase();
    let words: Vec<_> = text.split(' ').collect();
    let words = [&words[..], &[]][usize::from(text.is_empty())];
    let is_whole = words.len().is_multiple_of(4);
    is_whole.then_some(()).ok_or(WRONG_COUNT)?;
    let mut read = Output::default();
    for words in words.as_chunks().0 {
        let name = [words[0], "slave"][usize::from(words[0] == "replica")];
        let class = CLASSES.iter().position(|class| *class == name);
        read[class.ok_or(WRONG_CLASS)?] = Some(read_output_limit(words).ok_or(WRONG_SIZE)?);
    }
    Ok(read)
}

pub fn follow_output(read: Output) {
    for (limits, read) in OUTPUTS.iter().zip(read) {
        for (limit, read) in limits.iter().zip(read.into_iter().flatten()) {
            limit.store(read, Relaxed);
            IS_CHOSEN.store(true, Relaxed);
        }
    }
}

pub fn is_output_chosen() -> bool {
    IS_CHOSEN.load(Relaxed)
}

pub fn outputs() -> [[u64; 3]; 3] {
    OUTPUTS
        .each_ref()
        .map(|limits| limits.each_ref().map(|limit| limit.load(Relaxed)))
}

pub fn show_output() -> String {
    let shown = CLASSES.iter().zip(outputs());
    let shown =
        shown.map(|(class, [hard, soft, seconds])| format!("{class} {hard} {soft} {seconds}"));
    shown.collect::<Vec<_>>().join(" ")
}

fn raise(limit: u64, class: usize) -> usize {
    let least = match class {
        OF_REPLICA => SETTINGS[BACKLOG_SIZE].get() as u64,
        _ => 0,
    };
    match limit {
        0 => usize::MAX,
        _ => limit.max(least) as usize,
    }
}

pub fn most_unsent(class: usize) -> usize {
    raise(OUTPUTS[class][0].load(Relaxed), class)
}

pub fn most_waiting(class: usize) -> usize {
    match class {
        NORMAL => most_unsent(class).min(GUARD as usize),
        _ => most_unsent(class),
    }
}

pub fn soft_unsent(class: usize) -> (usize, u64) {
    let [_, soft, seconds] = &OUTPUTS[class];
    (raise(soft.load(Relaxed), class), seconds.load(Relaxed))
}

pub fn read_client_memory(text: &[u8]) -> Result<i64, &'static str> {
    if let Some(percent) = text.strip_suffix(b"%") {
        let percent = parse_number(percent, 0..=i64::MAX).ok_or(WRONG_MEMORY)?;
        return (percent <= 100).then_some(-percent).ok_or(TOO_MANY_PERCENT);
    }
    let text = [text, b"0"][usize::from(text.is_empty())];
    let size = str::from_utf8(text).ok().and_then(read_memory_limit);
    i64::try_from(size.ok_or(WRONG_MEMORY)?).or(Err(TOO_MANY_PERCENT))
}

pub fn show_client_memory() -> String {
    let limit = SETTINGS[CLIENT_MEMORY].get();
    let sign = ["", "%"][usize::from(limit < 0)];
    format!("{}{sign}", limit.abs())
}

pub fn most_client_memory() -> Option<usize> {
    let limit = SETTINGS[CLIENT_MEMORY].get();
    let size = limit.unsigned_abs() as usize;
    let most = match limit {
        0.. => size,
        _ => MEMORY_LIMIT.load(Relaxed) / 100 * size,
    };
    (most > 0).then_some(most.max(LEAST_CLIENT_MEMORY))
}

pub fn check_unread(length: usize, most: usize) -> io::Result<()> {
    if length > most {
        counts::add(TOO_LONG, 1);
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn read_open_files() -> rlimit {
    let mut files = rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe { getrlimit(RLIMIT_NOFILE, &mut files) };
    files
}

fn fit(clients: i64) -> i64 {
    let mut files = read_open_files();
    let needed = (clients + OWN_FILES) as u64;
    files.rlim_cur = needed.min(files.rlim_max).max(files.rlim_cur);
    unsafe { setrlimit(RLIMIT_NOFILE, &files) };
    let allowed = read_open_files().rlim_cur.min(needed) as i64;
    (allowed - OWN_FILES).max(1)
}

pub fn fit_to_open_files() {
    let setting = &SETTINGS[MOST_CLIENTS];
    setting.set(fit(setting.get()));
}

pub fn check(setting: &Setting, clients: i64) -> Result<(), String> {
    let fitting = fit(clients);
    let name = setting.name;
    let error = format!(
        "-ERR CONFIG SET failed (possibly related to argument '{name}') - The operating system \
         is not able to handle the specified number of clients, try with {fitting}\r\n"
    );
    (fitting == clients).then_some(()).ok_or(error)
}

async fn is_link(stream: &TcpStream) -> bool {
    let login = cluster::build_login();
    let mut start = vec![0; login.len() + LINK_START];
    let read = timeout(LOOK_LIMIT, stream.peek(&mut start)).await;
    let length = read.map_or(0, |read| read.unwrap_or(0));
    let parts = start[..length].split_at_checked(login.len());
    parts.is_some_and(|(given, rest)| {
        is_same(&login, given) && rest.windows(LINK.len()).any(|part| part == LINK)
    })
}

pub async fn refuse(mut stream: TcpStream, address: SocketAddr, is_full: bool) -> io::Result<()> {
    let turn = LOOKS.try_acquire();
    if !listening::denies(address.ip())
        && turn.is_ok()
        && is_link(&stream).await
        && let Some(client) = Client::new(&stream, address, true)
    {
        start(stream, client);
        return Ok(());
    }
    drop(turn);
    counts::add(REJECTED, 1);
    counts::add(REJECTED_PREFERRED, is_preferred(address.ip()).into());
    let full = match mode() {
        "cluster" => TOO_MANY_WITH_LINKS,
        _ => TOO_MANY,
    };
    let error = [listening::DENIED, full][usize::from(is_full)];
    stream.write_all(error.as_bytes()).await?;
    stream.shutdown().await?;
    let _ = timeout(LOOK_LIMIT, copy(&mut stream, &mut sink())).await;
    Ok(())
}
