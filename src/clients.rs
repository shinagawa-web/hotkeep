use std::collections::BTreeMap;
use std::fmt::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use tokio::task::AbortHandle;

use crate::blocking::Waiting;
use crate::channels::Subscriptions;
use crate::migrate::Migration;
use crate::replicas::Wait;
use crate::saving::Saving;
use crate::{
    ERROR_LIMIT, Key, SYNTAX_ERROR, Transaction, bulk, check_client_name, missing, shorten,
    show_text,
};

const SUBCOMMANDS: [(&str, usize); 10] = [
    ("getname", 2),
    ("id", 2),
    ("info", 2),
    ("list", 2),
    ("no-evict", 3),
    ("no-touch", 3),
    ("setinfo", 4),
    ("setname", 3),
    ("tracking", 3),
    ("unpause", 2),
];

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static CLIENTS: Mutex<BTreeMap<u64, Listed>> = Mutex::new(BTreeMap::new());

struct Listed {
    address: SocketAddr,
    name: Key,
    protocol: i64,
    database: usize,
}

pub struct Client {
    pub id: u64,
    pub protocol: i64,
    pub database: usize,
    pub is_asking: bool,
    pub is_reading: bool,
    pub leaves_idle_time: bool,
    pub waiting: Option<Waiting>,
    pub migration: Option<Migration>,
    pub stopped: Option<Transaction>,
    pub follower: Option<Key>,
    pub wait: Option<Wait>,
    pub saving: Option<Saving>,
    pub task: Arc<OnceLock<AbortHandle>>,
    pub subscriptions: Option<Subscriptions>,
    pub address: SocketAddr,
    pub is_monitor: bool,
    pub line: String,
}

impl Client {
    pub fn new(address: SocketAddr) -> Client {
        let id = NEXT_ID.fetch_add(1, Relaxed);
        let mut client = Client {
            id,
            protocol: 2,
            database: 0,
            is_asking: false,
            is_reading: false,
            leaves_idle_time: false,
            waiting: None,
            migration: None,
            stopped: None,
            follower: None,
            wait: None,
            saving: None,
            task: Arc::default(),
            subscriptions: None,
            address,
            is_monitor: false,
            line: String::new(),
        };
        client.change(2, None);
        client
    }

    pub fn change(&mut self, protocol: i64, name: Option<Key>) -> Option<()> {
        self.protocol = protocol;
        let mut clients = lock()?;
        let listed = clients.entry(self.id).or_insert_with(|| Listed {
            address: self.address,
            name: Key::default(),
            protocol,
            database: 0,
        });
        listed.protocol = protocol;
        if let Some(name) = name {
            listed.name = name;
        }
        Some(())
    }

    pub fn name(&self) -> Option<Key> {
        Some(lock()?.get(&self.id)?.name.clone())
    }

    pub fn select(&mut self, database: usize) -> Option<()> {
        self.database = database;
        lock()?.get_mut(&self.id)?.database = database;
        Some(())
    }

    fn leave(&self) -> Option<()> {
        lock()?.remove(&self.id);
        Some(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.leave();
    }
}

fn lock() -> Option<MutexGuard<'static, BTreeMap<u64, Listed>>> {
    CLIENTS.lock().ok()
}

pub fn count() -> Option<usize> {
    Some(lock()?.len())
}

pub fn check(subcommand: &[u8], count: usize) -> Result<&'static str, Vec<u8>> {
    let mut known = SUBCOMMANDS.iter();
    match known.find(|(name, _)| subcommand.eq_ignore_ascii_case(name.as_bytes())) {
        Some((name, expected)) if *expected == count => Ok(name),
        Some((name @ "tracking", least)) if *least < count => Ok(name),
        Some((name, _)) => {
            let error = format!("-ERR wrong number of arguments for 'client|{name}' command\r\n");
            Err(error.into_bytes())
        }
        None => {
            let shown = shorten(subcommand, ERROR_LIMIT);
            let end = b"'. Try CLIENT HELP.\r\n";
            Err([b"-ERR unknown subcommand '", &*shown, end].concat())
        }
    }
}

pub fn run(request: &[Key], client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
    let changed = match check(&request[1], request.len()) {
        Ok("getname") => {
            let name = client.name()?;
            if name.is_empty() {
                missing(client.protocol, replies);
                return Some(());
            }
            return bulk(&name, replies);
        }
        Ok("id") => {
            replies.extend(format!(":{}\r\n", client.id).into_bytes());
            return Some(());
        }
        Ok("info") => return show(client.id, client.id, client.protocol, replies),
        Ok("list") => return show(0, u64::MAX, client.protocol, replies),
        Ok("setname") => match check_client_name(&request[2]) {
            Ok(()) => {
                client.change(client.protocol, Some(request[2].clone()))?;
                Ok(())
            }
            Err(error) => Err(error.into()),
        },
        Ok("setinfo") => check_information(&request[2], &request[3]),
        Ok("tracking") => match &request[2..] {
            [option] if option.eq_ignore_ascii_case(b"OFF") => Ok(()),
            _ => Err(SYNTAX_ERROR.into()),
        },
        Ok("unpause") => Ok(()),
        Ok("no-touch") => check_switch(&request[2])
            .map(|()| client.leaves_idle_time = request[2].eq_ignore_ascii_case(b"ON")),
        Ok(_) => check_switch(&request[2]),
        Err(error) => Err(error),
    };
    match changed {
        Ok(()) => replies.extend(b"+OK\r\n"),
        Err(error) => replies.extend(error),
    }
    Some(())
}

fn show(first: u64, last: u64, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut text = String::new();
    for (id, listed) in lock()?.range(first..=last) {
        let name = String::from_utf8_lossy(&listed.name);
        let Listed {
            address,
            protocol,
            database,
            ..
        } = listed;
        let line = format!("id={id} addr={address} name={name} db={database} resp={protocol}");
        writeln!(text, "{line}").ok()?;
    }
    show_text(&text, protocol, replies)
}

fn check_information(option: &[u8], value: &[u8]) -> Result<(), Vec<u8>> {
    let shown = shorten(option, option.len());
    let is_known = [b"LIB-NAME".as_slice(), b"LIB-VER"]
        .iter()
        .any(|known| option.eq_ignore_ascii_case(known));
    if !is_known {
        return Err([b"-ERR Unrecognized option '", &*shown, b"'\r\n"].concat());
    }
    check_client_name(value).map_err(|_| {
        let end = b" cannot contain spaces, newlines or special characters.\r\n";
        [b"-ERR ", &*shown, end].concat()
    })
}

fn check_switch(value: &[u8]) -> Result<(), Vec<u8>> {
    let is_switch = value.eq_ignore_ascii_case(b"ON") || value.eq_ignore_ascii_case(b"OFF");
    is_switch.then_some(()).ok_or(SYNTAX_ERROR.into())
}
