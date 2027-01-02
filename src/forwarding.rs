use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::clients::Client;
use crate::{Key, Outcome, cluster, commands, parse_number, replicas, source};

/// How many servers are asked one after another for the same request.
const MOST_SERVERS: usize = 5;
/// How many links to one server wait for the next request, in each thread.
const MOST_IDLE: usize = 256;
const UNREACHED: &str = "-CLUSTERDOWN The server of the hash slot cannot be reached\r\n";
const NOT_ANSWERED: &str = "-ERR No answer from the server of the hash slot, which may have run \
    the command\r\n";
/// Commands that change the connection or wait.
const KEPT_HERE: [&[u8]; 10] = [
    b"BLMOVE",
    b"BLMPOP",
    b"BLPOP",
    b"BRPOP",
    b"BRPOPLPUSH",
    b"BZMPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"MIGRATE",
    b"WATCH",
];
/// Commands whose rights are also checked while they run, which the other server does for its own
/// user and not for the client.
const CHECKED_INSIDE: [&[u8]; 8] = [
    b"EVAL",
    b"EVALSHA",
    b"EVALSHA_RO",
    b"EVAL_RO",
    b"FCALL",
    b"FCALL_RO",
    b"SORT",
    b"SORT_RO",
];

type Link = BufReader<TcpStream>;
/// The address of a server and the version of the protocol.
type Target = (String, u16, i64);

thread_local! {
    static IDLE: RefCell<BTreeMap<Target, Vec<Link>>> = const { RefCell::new(BTreeMap::new()) };
}

/// A request that another server of the cluster answers.
pub struct Forwarding {
    request: Vec<u8>,
    sent_back: Vec<u8>,
    protocol: i64,
}

/// Reads where MOVED and ASK point to, and whether it is ASK.
fn read_target(reply: &[u8], protocol: i64) -> Option<(Target, bool)> {
    let text = str::from_utf8(reply).ok()?;
    let is_asking = text.starts_with("-ASK ");
    (is_asking || text.starts_with("-MOVED ")).then_some(())?;
    let (host, port) = text.split_whitespace().nth(2)?.rsplit_once(':')?;
    let port = port.parse().ok().filter(|_| !host.is_empty())?;
    let (host, port) = cluster::find_reached(host, port);
    Some(((host, port, protocol), is_asking))
}

pub fn prepare(
    name: &[u8],
    request: &[Key],
    error: Option<&str>,
    client: &Client,
) -> Option<Box<Forwarding>> {
    let error = error.filter(|_| cluster::FORWARDS.is_on())?;
    read_target(error.as_bytes(), client.protocol)?;
    let waits = name.starts_with(b"XREAD")
        && request
            .iter()
            .any(|word| word.eq_ignore_ascii_case(b"BLOCK"));
    let is_kept = KEPT_HERE.contains(&name) || waits || commands::names_channels(name);
    let knows_clusters =
        client.listed.can_redirect() || client.has_asked || client.tracker.is_some();
    let needs_user = !client.is_unlimited && CHECKED_INSIDE.contains(&name);
    if is_kept || knows_clusters || needs_user {
        return None;
    }
    let words: Vec<_> = request.iter().map(|word| &**word).collect();
    Some(Box::new(Forwarding {
        request: cluster::build(&words)?,
        sent_back: error.into(),
        protocol: client.protocol,
    }))
}

async fn read_reply(link: &mut Link, reply: &mut Vec<u8>) -> io::Result<()> {
    let mut left = 1;
    while left > 0 {
        left -= 1;
        let start = reply.len();
        link.read_until(b'\n', reply).await?;
        let line = reply[start..].strip_suffix(b"\r\n");
        let (kind, number) = line
            .and_then(<[u8]>::split_first)
            .ok_or(ErrorKind::UnexpectedEof)?;
        let number = parse_number(number, 0..=i64::MAX / 4).unwrap_or(0) as u64;
        let is_missing = reply[start + 1] == b'-';
        match kind_of(*kind) {
            Part::Text if !is_missing => {
                let length = number + 2;
                let read = link.take(length).read_to_end(reply).await?;
                (read as u64 == length)
                    .then_some(())
                    .ok_or(ErrorKind::UnexpectedEof)?;
            }
            Part::Parts(each) => left += number * each,
            _ => {}
        }
    }
    Ok(())
}

enum Part {
    Line,
    Text,
    Parts(u64),
}

fn kind_of(first: u8) -> Part {
    match first {
        b'$' | b'=' | b'!' => Part::Text,
        b'*' | b'~' | b'>' => Part::Parts(1),
        b'%' => Part::Parts(2),
        _ => Part::Line,
    }
}

async fn open(target: &Target) -> io::Result<Link> {
    let (host, port, protocol) = target;
    let stream = source::connect((host.as_str(), *port)).await?;
    stream.set_nodelay(true)?;
    let mut link = BufReader::new(stream);
    let login = replicas::list_login();
    let login = login.iter().map(Vec::as_slice);
    let login: Vec<_> = [&b"AUTH"[..]].into_iter().chain(login).collect();
    // The other server answers this link with MOVED, and does not pass requests on itself.
    let steps = [
        (login.len() > 1).then_some(login),
        (*protocol == 3).then(|| vec![&b"HELLO"[..], b"3"]),
        Some(vec![b"CLIENT", b"CAPA", b"redirect"]),
    ];
    for step in steps.iter().flatten() {
        let request = cluster::build(step).unwrap_or_default();
        link.get_mut().write_all(&request).await?;
        let mut reply = Vec::new();
        read_reply(&mut link, &mut reply).await?;
        (reply[0] != b'-')
            .then_some(())
            .ok_or(ErrorKind::PermissionDenied)?;
    }
    Ok(link)
}

fn take_idle(target: &Target) -> Option<Link> {
    IDLE.with_borrow_mut(|idle| {
        let links = idle.get_mut(target)?;
        let is_open = |link: &Link| {
            let read = link.get_ref().try_read(&mut [0]);
            read.is_err_and(|error| error.kind() == ErrorKind::WouldBlock)
        };
        while let Some(link) = links.pop() {
            if is_open(&link) {
                return Some(link);
            }
        }
        idle.remove(target);
        None
    })
}

fn keep(target: Target, link: Link) {
    IDLE.with_borrow_mut(|idle| {
        let links = idle.entry(target).or_default();
        if links.len() < MOST_IDLE {
            links.push(link);
        }
    });
}

impl Forwarding {
    async fn ask(&self, target: Target, is_asking: bool, limit: Duration) -> Outcome<Vec<u8>> {
        let mut link = match take_idle(&target) {
            Some(link) => link,
            None => {
                let opened = timeout(limit, open(&target)).await;
                opened.ok().and_then(Result::ok).ok_or(UNREACHED)?
            }
        };
        let asked = async {
            let mut reply = Vec::new();
            if is_asking {
                link.get_mut().write_all(b"*1\r\n$6\r\nASKING\r\n").await?;
                read_reply(&mut link, &mut reply).await?;
                reply.clear();
            }
            link.get_mut().write_all(&self.request).await?;
            read_reply(&mut link, &mut reply).await?;
            io::Result::Ok(reply)
        };
        let reply = timeout(limit, asked).await;
        let reply = reply.ok().and_then(Result::ok).ok_or(NOT_ANSWERED)?;
        keep(target, link);
        Ok(reply)
    }

    pub async fn run(mut self, replies: &mut Vec<u8>) {
        let limit = cluster::time_limit();
        for _ in 0..MOST_SERVERS {
            let Some((target, is_asking)) = read_target(&self.sent_back, self.protocol) else {
                break;
            };
            let reply = self.ask(target, is_asking, limit).await;
            self.sent_back = reply.unwrap_or_else(Into::into);
        }
        replies.extend(self.sent_back);
    }
}
