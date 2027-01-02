use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::{io, mem};

use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::measures::hold;
use crate::replicas::PORT;
use crate::scripts::WORKERS;
use crate::{accept, cluster, parse_number, users};

pub const SETTINGS: [&str; 2] = ["bind", "port"];
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const OUT_OF_RANGE: &str = "argument must be between 0 and 65535 inclusive";
const NO_PORT: &str = "Unable to listen on this port. Check server logs.";
const NO_ADDRESS: &str = "Failed to bind to specified addresses.";
const PORT_STAYS: &str = "the port cannot change in a cluster";
const PASSWORD_NEEDED: &str = "set a password to listen on an address that is not loopback";

pub const DENIED: &str = "-DENIED Running in protected mode because protected mode is enabled and \
    no password is set for the default user. In this mode connections are only accepted from the \
    loopback interface. If you want to connect from external computers, you may adopt one of the \
    following solutions: 1) Just disable protected mode sending the command 'CONFIG SET \
    protected-mode no' from the loopback interface by connecting from the same host the server is \
    running, however MAKE SURE it's not publicly accessible from internet if you do so. Use CONFIG \
    REWRITE to make this change permanent. 2) Alternatively you can just disable the protected \
    mode by editing the configuration file, and setting the protected mode option to 'no', and \
    then restarting the server. 3) If you started the server manually just for testing, restart it \
    with the '--protected-mode no' option. 4) Set up an authentication password for the default \
    user. NOTE: You only need to do one of the above things in order for the server to start \
    accepting connections from the outside.\r\n";

static OPEN: Mutex<Vec<Listener>> = Mutex::new(Vec::new());
static TURN: Mutex<()> = Mutex::new(());

struct Listener {
    place: SocketAddr,
    own: TcpListener,
    waiting: Vec<(Handle, tokio::net::TcpListener)>,
    tasks: Vec<AbortHandle>,
}

#[derive(Default)]
pub struct Change {
    addresses: Option<Vec<IpAddr>>,
    port: Option<u16>,
    first: String,
}

impl Listener {
    fn open(place: SocketAddr) -> io::Result<Listener> {
        let own = TcpListener::bind(place)?;
        own.set_nonblocking(true)?;
        let mut waiting = Vec::new();
        for worker in WORKERS.get().into_iter().flatten() {
            let _entered = worker.enter();
            let listener = tokio::net::TcpListener::from_std(own.try_clone()?)?;
            waiting.push((worker.clone(), listener));
        }
        Ok(Listener {
            place,
            own,
            waiting,
            tasks: Vec::new(),
        })
    }

    fn start(&mut self) {
        let waiting = mem::take(&mut self.waiting).into_iter();
        let started = waiting.map(|(worker, own)| worker.spawn(accept(own)).abort_handle());
        self.tasks.extend(started);
    }

    fn close(self) {
        self.tasks.iter().for_each(AbortHandle::abort);
        let _ = TcpStream::from(OwnedFd::from(self.own)).shutdown(Shutdown::Both);
    }
}

pub fn open(addresses: &[IpAddr], port: u16) -> crate::Result<()> {
    for address in addresses {
        let opened = Listener::open((*address, port).into());
        let opened = opened.map_err(|error| format!("cannot listen on {address}: {error}"))?;
        hold(&OPEN).push(opened);
    }
    Ok(())
}

pub fn start() {
    hold(&OPEN).iter_mut().for_each(Listener::start);
}

pub fn denies(address: IpAddr) -> bool {
    users::is_open() && cluster::PROTECTS.is_on() && !address.to_canonical().is_loopback()
}

pub fn show_addresses() -> String {
    let open = hold(&OPEN);
    let shown = open.iter().map(|listener| listener.place.ip().to_string());
    shown.collect::<Vec<_>>().join(" ")
}

fn replace(wanted: &[SocketAddr]) -> io::Result<()> {
    let mut open = hold(&OPEN);
    let before: Vec<_> = open.iter().map(|listener| listener.place).collect();
    let added = wanted.iter().filter(|place| !before.contains(place));
    let added: Vec<_> = added.copied().collect();
    let (mut kept, mut left): (Vec<_>, Vec<_>) = mem::take(&mut *open)
        .into_iter()
        .partition(|listener| wanted.contains(&listener.place));
    let gone: Vec<_> = left.iter().map(|listener| listener.place).collect();
    let is_every = |place: &SocketAddr| place.ip().is_unspecified();
    let overlaps = gone
        .iter()
        .any(|place| wanted.iter().any(|new| new.port() == place.port()))
        && gone.iter().chain(&added).any(is_every);
    if overlaps {
        left.drain(..).for_each(Listener::close);
    }
    let opened: io::Result<Vec<_>> = added.into_iter().map(Listener::open).collect();
    let is_changed = opened.as_ref().map(drop);
    let is_changed = is_changed.map_err(|error| error.kind().into());
    let order = [&before, wanted][usize::from(is_changed.is_ok())];
    match opened {
        Ok(opened) => {
            left.into_iter().for_each(Listener::close);
            kept.extend(opened);
        }
        Err(_) if overlaps => kept.extend(gone.into_iter().flat_map(Listener::open)),
        Err(_) => kept.extend(left),
    }
    kept.iter_mut().for_each(Listener::start);
    kept.sort_by_key(|listener| order.iter().position(|place| *place == listener.place));
    *open = kept;
    is_changed
}

impl Change {
    pub fn read(&mut self, name: &str, value: &[u8]) -> Result<(), &'static str> {
        if self.first.is_empty() {
            self.first = name.into();
        }
        if name == "port" {
            let port = parse_number(value, i64::MIN..=i64::MAX).ok_or(NO_NUMBER)?;
            let port = u16::try_from(port).or(Err(OUT_OF_RANGE))?;
            let is_fixed = cluster::is_on() && port != PORT.load(Relaxed);
            (!is_fixed).then_some(()).ok_or(PORT_STAYS)?;
            self.port = Some(port).filter(|port| *port > 0);
            return self.port.map(drop).ok_or(NO_PORT);
        }
        let words = str::from_utf8(value).or(Err(NO_ADDRESS))?.split(' ');
        let addresses = words.map(str::parse).collect::<Result<Vec<_>, _>>();
        let addresses: Vec<IpAddr> = addresses.or(Err(NO_ADDRESS))?;
        let mut places = addresses.iter().enumerate();
        let is_twice = places.any(|(place, address)| addresses[..place].contains(address));
        (!is_twice).then_some(()).ok_or(NO_ADDRESS)?;
        self.addresses = Some(addresses);
        Ok(())
    }

    pub fn make(self, password: Option<&[u8]>) -> Result<(), (String, &'static str)> {
        if self.first.is_empty() {
            return Ok(());
        }
        let mut addresses = self.addresses.iter().flatten();
        let has_password = password.map_or_else(users::needs_login, |text| !text.is_empty());
        let is_safe = has_password || addresses.all(IpAddr::is_loopback);
        let error = || ("bind".into(), PASSWORD_NEEDED);
        is_safe.then_some(()).ok_or_else(error)?;
        let _turn = hold(&TURN);
        let port = self.port.unwrap_or(PORT.load(Relaxed));
        let old = || hold(&OPEN).iter().map(|one| one.place.ip()).collect();
        let addresses = self.addresses.unwrap_or_else(old);
        let wanted = addresses.into_iter().map(|address| (address, port).into());
        let reason = [NO_ADDRESS, NO_PORT][usize::from(self.first == "port")];
        replace(&wanted.collect::<Vec<_>>()).or(Err((self.first, reason)))?;
        PORT.store(port, Relaxed);
        Ok(())
    }
}
