use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(5);
const TIME_TO_ANSWER: Duration = Duration::from_millis(300);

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

fn wait_a_moment_for_key(proxy: &Proxy) {
    let deadline = Instant::now() + TIME_TO_ANSWER;
    while !proxy.is_sent.load(SeqCst) && Instant::now() < deadline {
        sleep(PAUSE);
    }
}

#[test]
fn a_transaction_goes_on_while_another_client_moves_its_key() {
    let [(source, mut connection), (target, mut other)] = [(); 2].map(|()| start());
    assert_eq!(ask(&mut connection, "SET {k}first 1"), "+OK");
    assert_eq!(ask(&mut connection, "SET k old"), "+OK");
    let [first, second] = [(); 2].map(|()| Proxy::start(&target));
    let mut writer = source.connect("writer: ");
    assert_eq!(ask(&mut writer, "MULTI"), "+OK");
    let line = format!("MIGRATE 127.0.0.1 {} {{k}}first 0 20000", first.port);
    for line in [&line, "SET k new"] {
        assert_eq!(ask(&mut writer, line), "+QUEUED");
    }
    writer.send(&request(&[b"EXEC"]));
    first.wait_for_key();
    let mut mover = source.connect("mover: ");
    let port = second.port.to_string();
    let words = [b"MIGRATE", &b"127.0.0.1"[..], port.as_bytes()];
    let words = [&words[..], &[b"k", b"0", b"20000"]].concat();
    mover.send(&request(&words));
    wait_a_moment_for_key(&second);
    first.release();
    let early = writer.receive_for(TIME_TO_ANSWER).0;
    second.release();
    assert_eq!(receive(&mut mover), "+OK");
    let mut replies = early;
    replies.extend(writer.receive_exactly(b"*2\r\n+OK\r\n+OK\r\n".len() - replies.len()));
    assert_eq!(replies, b"*2\r\n+OK\r\n+OK\r\n");
    let values = [&mut connection, &mut other].map(|server| ask(server, "GET k"));
    assert!(values.contains(&"new".into()), "{values:?}");
}
