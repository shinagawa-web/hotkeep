use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use libc::{RLIMIT_NOFILE, getrlimit, rlimit, setrlimit};
use tokio::io::{AsyncWriteExt, copy, sink};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::clients::Client;
use crate::counts::{self, REJECTED};
use crate::measures::{MOST_CLIENTS, SETTINGS, Setting, hold};
use crate::{PASSWORD, cluster, is_same, mode, start};

const OWN_FILES: i64 = 32;
const TOO_MANY: &str = "-ERR max number of clients reached\r\n";
const TOO_MANY_WITH_LINKS: &str = "-ERR max number of clients + cluster connections reached\r\n";
const LINK: &[u8] = b"$14\r\nHOTKEEP";
const LINK_START: usize = 128;
const LOOK_LIMIT: Duration = Duration::from_millis(100);

static LOOKS: Semaphore = Semaphore::const_new(16);

pub fn most_clients() -> usize {
    SETTINGS[MOST_CLIENTS].get() as usize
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
    let password = hold(&PASSWORD).clone();
    let login = cluster::build(&[b"AUTH", &password]);
    let login = login.filter(|_| !password.is_empty()).unwrap_or_default();
    let mut start = vec![0; login.len() + LINK_START];
    let read = timeout(LOOK_LIMIT, stream.peek(&mut start)).await;
    let length = read.map_or(0, |read| read.unwrap_or(0));
    let parts = start[..length].split_at_checked(login.len());
    parts.is_some_and(|(given, rest)| {
        is_same(&login, given) && rest.windows(LINK.len()).any(|part| part == LINK)
    })
}

pub async fn refuse(mut stream: TcpStream, address: SocketAddr) -> io::Result<()> {
    let turn = LOOKS.try_acquire();
    if turn.is_ok()
        && is_link(&stream).await
        && let Some(client) = Client::new(&stream, address, usize::MAX)
    {
        start(stream, client);
        return Ok(());
    }
    drop(turn);
    counts::add(REJECTED, 1);
    let error = match mode() {
        "cluster" => TOO_MANY_WITH_LINKS,
        _ => TOO_MANY,
    };
    stream.write_all(error.as_bytes()).await?;
    stream.shutdown().await?;
    let _ = timeout(LOOK_LIMIT, copy(&mut stream, &mut sink())).await;
    Ok(())
}
