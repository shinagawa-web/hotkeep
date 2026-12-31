use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(5);

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap().trim_end().to_string();
    let Some(length) = line.strip_prefix('$').filter(|length| *length != "-1") else {
        return line;
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8_lossy(&text).trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_done() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn start() -> (OwnServer, Connection) {
    let port = free_port().unwrap().to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
    arguments.extend(["--cluster-config-file", "nodes.conf"]);
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    let reply = ask(&mut connection, "CLUSTER ADDSLOTSRANGE 0 16383");
    assert_eq!(reply, "+OK");
    wait_until(|| ask(&mut connection, "CLUSTER INFO").contains("cluster_state:ok"));
    (server, connection)
}

struct Proxy {
    port: u16,
    is_sent: Arc<AtomicBool>,
    is_open: Arc<AtomicBool>,
}

fn pass_on(mut from: TcpStream, mut to: TcpStream, is_sent: &AtomicBool, is_open: &AtomicBool) {
    let mut bytes = [0; 4096];
    let mut seen: Vec<u8> = Vec::new();
    while let Ok(count @ 1..) = from.read(&mut bytes) {
        seen.extend(&bytes[..count]);
        if seen.windows(7).any(|word| word == b"RESTORE") {
            is_sent.store(true, SeqCst);
            wait_until(|| is_open.load(SeqCst));
        }
        if to.write_all(&bytes[..count]).is_err() {
            return;
        }
    }
}

impl Proxy {
    fn start(target: &OwnServer) -> Proxy {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (port, to) = (listener.local_addr().unwrap().port(), target.port());
        let [is_sent, is_open] = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
        let (sent, open) = (is_sent.clone(), is_open.clone());
        spawn(move || {
            let source = listener.accept().unwrap().0;
            let target = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).unwrap();
            let [back, front] = [&source, &target].map(|stream| stream.try_clone().unwrap());
            let always = AtomicBool::new(true);
            spawn(move || pass_on(front, back, &always, &always));
            pass_on(source, target, &sent, &open);
        });
        Proxy {
            port,
            is_sent,
            is_open,
        }
    }

    fn release(&self) {
        self.is_open.store(true, SeqCst);
    }

    fn wait_for_key(&self) {
        wait_until(|| self.is_sent.load(SeqCst));
    }
}

fn restore_after(options: &str, value_at_target: Option<&str>, reply: &str) {
    let [(source, mut connection), (target, mut other)] = [(); 2].map(|()| start());
    assert_eq!(ask(&mut connection, "SET {k}new new"), "+OK");
    connection.send(&request(&[b"DUMP", b"{k}new"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = String::from_utf8(length).unwrap();
    let length: usize = length.trim_end()[1..].parse().unwrap();
    let value = connection.receive_exactly(length + 2);
    assert_eq!(ask(&mut connection, "SET k old"), "+OK");
    if let Some(value) = value_at_target {
        assert_eq!(ask(&mut other, &format!("SET k {value}")), "+OK");
    }
    let proxy = Proxy::start(&target);
    let mut mover = source.connect("mover: ");
    assert_eq!(ask(&mut mover, "MULTI"), "+OK");
    let line = format!("MIGRATE 127.0.0.1 {} k 0 20000{options}", proxy.port);
    assert_eq!(ask(&mut mover, &line), "+QUEUED");
    let restore = [b"RESTORE", &b"k"[..], b"0", &value[..length], b"REPLACE"];
    mover.send(&request(&restore));
    assert_eq!(receive(&mut mover), "+QUEUED");
    let script = "EVAL return(redis.call('APPEND',KEYS[1],'er')) 1 k";
    assert_eq!(ask(&mut mover, script), "+QUEUED");
    mover.send(&request(&[b"EXEC"]));
    proxy.wait_for_key();
    proxy.release();
    assert_eq!(receive(&mut mover), "*3");
    let first = receive(&mut mover);
    assert!(first.starts_with(reply), "{first}");
    assert_eq!(receive(&mut mover), "+OK");
    assert_eq!(receive(&mut mover), ":5");
    assert_eq!(ask(&mut connection, "GET k"), "newer");
    let left = value_at_target.unwrap_or("old");
    assert_eq!(ask(&mut other, "GET k"), left);
}

#[test]
fn a_copied_key_is_free_for_the_next_command() {
    restore_after(" COPY", None, "+OK");
}

#[test]
fn a_refused_key_is_free_for_the_next_command() {
    restore_after("", Some("there"), "-ERR Target instance replied");
}
