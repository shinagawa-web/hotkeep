use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{free_port, request, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const DATABASES: usize = 3;
const KEYS: u64 = 10_000;
const TOGETHER: usize = 200;
const PART: usize = 4 << 20;
const FILL: &str = "local rest = string.rep('x', 2000) \
    for i = 0, 9999 do \
        redis.call('SET', 'key:' .. i, ARGV[1] .. i .. rest) \
    end \
    return redis.status_reply('OK')";

type Data = Vec<BTreeMap<String, String>>;

struct Client {
    stream: BufReader<TcpStream>,
    offset: usize,
}

impl Client {
    fn connect(port: u16) -> Client {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
                stream.set_read_timeout(Some(PATIENCE)).unwrap();
                let stream = BufReader::new(stream);
                return Client { stream, offset: 0 };
            }
            assert!(Instant::now() < deadline, "no server on port {port}");
            sleep(PAUSE);
        }
    }

    fn send(&mut self, line: &str) {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        self.stream.get_mut().write_all(&request(&words)).unwrap();
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        self.stream.read_line(&mut line).unwrap();
        assert!(line.ends_with("\r\n"), "closed after {line:?}");
        self.offset += line.len();
        line.trim_end().into()
    }

    fn read(&mut self) -> Vec<String> {
        let line = self.read_line();
        let length = line.get(1..).and_then(|length| length.parse().ok());
        match (line.chars().next(), length) {
            (Some('$'), Some(length)) => {
                let text = self.take(length);
                self.take(2);
                self.offset += length + 2;
                vec![text]
            }
            (Some('*'), Some(count)) => (0..count).flat_map(|_| self.read()).collect(),
            _ => vec![line],
        }
    }

    fn ask(&mut self, line: &str) -> Vec<String> {
        self.send(line);
        self.read()
    }

    fn change(&mut self, line: &str) {
        let reply = self.ask(line);
        assert!(!reply[0].starts_with('-'), "{line}: {reply:?}");
    }

    fn fill(&mut self) {
        // Valkey would write the values packed, and hotkeep may not know the setting.
        self.ask("CONFIG SET rdbcompression no");
        for database in 0..DATABASES {
            self.change(&format!("SELECT {database}"));
            let start = format!("{database}-");
            let words = ["EVAL", FILL, "0", &start].map(str::as_bytes);
            self.stream.get_mut().write_all(&request(&words)).unwrap();
            assert_eq!(self.read(), ["+OK"]);
        }
    }

    fn read_all(&mut self) -> Data {
        let read = |database| {
            self.change(&format!("SELECT {database}"));
            let keys = self.ask("KEYS *");
            let mut all = BTreeMap::new();
            for keys in keys.chunks(1000) {
                let values = self.ask(&format!("MGET {}", keys.join(" ")));
                all.extend(keys.iter().cloned().zip(values));
            }
            all
        };
        (0..DATABASES).map(read).collect()
    }

    fn take(&mut self, length: usize) -> String {
        let mut bytes = vec![0; length];
        self.stream.read_exact(&mut bytes).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

struct Numbers(u64);

impl Numbers {
    fn next(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

fn write_some(client: &mut Client, numbers: &mut Numbers) {
    let mut lines = vec![format!("SELECT {}", numbers.next(DATABASES as u64))];
    for _ in 0..TOGETHER {
        let kind = numbers.next(4);
        let mut key = || format!("key:{}", numbers.next(KEYS));
        lines.push(match kind {
            0 => format!("DEL {}", key()),
            1 => format!("MSET {} a {} b {} c", key(), key(), key()),
            _ => format!("SET {} new-{}", key(), key()),
        });
    }
    lines.iter().for_each(|line| client.send(line));
    for line in lines {
        let reply = client.read();
        assert!(!reply[0].starts_with('-'), "{line}: {reply:?}");
    }
}

// The file of a copy, of which more is read only when it is needed.
struct Copied<'a> {
    replica: &'a mut Client,
    read: usize,
    between: &'a mut dyn FnMut(usize),
}

impl Copied<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut bytes = [0; N];
        self.replica.stream.read_exact(&mut bytes).unwrap();
        self.count(N);
        bytes
    }

    fn count(&mut self, length: usize) {
        let before = self.read / PART;
        self.read += length;
        for part in before..self.read / PART {
            (self.between)(part);
        }
    }

    fn take_length(&mut self) -> Result<usize, usize> {
        let [first] = self.take();
        let low = usize::from(first & 0x3f);
        match first >> 6 {
            0 => Ok(low),
            1 => Ok(low << 8 | usize::from(self.take::<1>()[0])),
            2 if low == 0 => Ok(u32::from_be_bytes(self.take()) as usize),
            2 => Ok(u64::from_be_bytes(self.take()) as usize),
            _ => Err(1 << low),
        }
    }

    fn take_text(&mut self) -> String {
        match self.take_length() {
            Ok(length) => {
                let text = self.replica.take(length);
                self.count(length);
                text
            }
            Err(length) => {
                assert!(length <= 4, "a packed text");
                for _ in 0..length {
                    self.take::<1>();
                }
                String::new()
            }
        }
    }

    fn take_all(&mut self) -> (Data, usize) {
        let mut data = vec![BTreeMap::new(); DATABASES];
        let (mut database, mut selected) = (0, 0);
        self.take::<9>();
        loop {
            match self.take::<1>()[0] {
                0xfa => {
                    let name = self.take_text();
                    let value = self.take_text();
                    if name == "repl-stream-db" {
                        selected = value.parse().unwrap_or(0);
                    }
                }
                0xfb => drop([self.take_length(), self.take_length()]),
                0xfe => database = self.take_length().unwrap(),
                0xff => break,
                0 => {
                    let (key, value) = (self.take_text(), self.take_text());
                    let before = data[database].insert(key, value);
                    assert_eq!(before, None, "a key comes twice");
                }
                kind => panic!("the copy has a part of the kind {kind}"),
            }
        }
        self.take::<8>();
        (data, selected)
    }
}

fn apply(words: &[String], data: &mut Data, selected: &mut usize) {
    let name = words[0].to_ascii_uppercase();
    match &*name {
        "SELECT" => *selected = words[1].parse().unwrap(),
        "SET" => drop(data[*selected].insert(words[1].clone(), words[2].clone())),
        "MSET" => {
            let pairs = words[1..].chunks(2);
            data[*selected].extend(pairs.map(|pair| (pair[0].clone(), pair[1].clone())));
        }
        "DEL" | "UNLINK" => words[1..].iter().for_each(|key| {
            data[*selected].remove(key);
        }),
        "SWAPDB" => data.swap(words[1].parse().unwrap(), words[2].parse().unwrap()),
        "FLUSHDB" => data[*selected].clear(),
        "FLUSHALL" => data.iter_mut().for_each(BTreeMap::clear),
        "PING" | "TOUCH" | "REPLCONF" | "MULTI" | "EXEC" => {}
        _ => panic!("the change {words:?} is not known"),
    }
}

fn expect_same(data: &Data, other: &Data) {
    for (database, (one, other)) in data.iter().zip(other).enumerate() {
        let missing = one
            .iter()
            .find(|(key, value)| other.get(*key) != Some(value));
        let more = other.keys().find(|key| !one.contains_key(*key));
        assert_eq!((missing, more), (None, None), "in the database {database}");
    }
}

fn copy_while(changes: &[&[&str]]) {
    let source = start_server();
    let mut client = Client::connect(source.port());
    client.fill();
    let mut replica = Client::connect(source.port());
    replica.ask("REPLCONF capa eof capa psync2");
    let line = replica.ask("PSYNC ? -1").remove(0);
    let offset: usize = line.rsplit(' ').next().unwrap().parse().unwrap();
    let mut mark = String::new();
    while mark.is_empty() {
        mark = replica.read_line();
    }
    let mark = mark.strip_prefix("$EOF:").unwrap().len();
    let mut numbers = Numbers(7);
    let mut done = 0;
    let mut between = |part: usize| {
        write_some(&mut client, &mut numbers);
        for line in changes.get(part).copied().unwrap_or_default() {
            client.change(line);
            write_some(&mut client, &mut numbers);
        }
        done = part + 1;
    };
    let mut copied = Copied {
        replica: &mut replica,
        read: 0,
        between: &mut between,
    };
    let (mut data, mut selected) = copied.take_all();
    replica.take(mark);
    assert!(done > 0, "the copy is too short");
    for line in changes.iter().skip(done).copied().flatten() {
        client.change(line);
    }
    replica.send(&format!("REPLCONF ACK {offset}"));
    let deadline = Instant::now() + PATIENCE;
    while !client.ask("INFO replication")[0].contains("state=online") {
        assert!(Instant::now() < deadline, "the replica does not get ready");
        sleep(PAUSE);
    }
    replica.send(&format!("REPLCONF ACK {offset}"));
    write_some(&mut client, &mut numbers);
    client.change("SET last 1");
    replica.offset = offset;
    loop {
        let words = replica.read();
        apply(&words, &mut data, &mut selected);
        if words[1..] == ["last", "1"] {
            break;
        }
    }
    let info = client.ask("INFO replication").remove(0);
    let sent = format!("master_repl_offset:{}\r\n", replica.offset);
    assert!(info.contains(&sent), "{sent} is not in {info}");
    expect_same(&client.read_all(), &data);
}

#[test]
fn databases_are_swapped_during_the_copy() {
    copy_while(&[
        &["SWAPDB 0 1"],
        &[],
        &["SWAPDB 1 2", "SWAPDB 0 0"],
        &["SWAPDB 0 2"],
    ]);
}

#[test]
fn a_database_is_emptied_during_the_copy() {
    copy_while(&[&["SELECT 1", "FLUSHDB"], &["SWAPDB 0 1"], &["FLUSHDB"]]);
}

// Valkey starts a copy again when all databases are emptied.
fn is_valkey(client: &mut Client) -> bool {
    client.ask("INFO server")[0].contains("server_name:valkey")
}

#[test]
fn all_databases_are_emptied_during_the_copy() {
    if is_valkey(&mut Client::connect(start_server().port())) {
        return;
    }
    copy_while(&[&["SWAPDB 0 2"], &["FLUSHALL"]]);
}

// The server of the other tests may be a hotkeep, so the Valkey is found on its own.
struct Valkey {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Valkey {
    fn start() -> Option<Valkey> {
        let port = free_port().unwrap();
        let dir = env::temp_dir().join(format!("valkey-with-flushes-{port}"));
        fs::create_dir(&dir).unwrap();
        let program = env::var_os("VALKEY_BIN").unwrap_or_else(|| "valkey-server".into());
        let log = File::create(dir.join("log")).unwrap();
        let child = Command::new(program)
            .args(["--port", &port.to_string(), "--bind", "127.0.0.1"])
            .args(["--save", "", "--repl-diskless-load", "swapdb"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(log)
            .spawn();
        let Ok(child) = child else {
            fs::remove_dir_all(&dir).unwrap();
            return None;
        };
        Some(Valkey { child, port, dir })
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap()
    }
}

impl Drop for Valkey {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_valkey_is_copied_once_while_clients_empty_and_swap_databases() {
    let Some(valkey) = Valkey::start() else {
        return;
    };
    let source = start_server();
    let mut client = Client::connect(source.port());
    client.fill();
    let mut replica = Client::connect(valkey.port);
    let ends = AtomicBool::new(false);
    let is_ready = scope(|scope| {
        for number in 1..3 {
            let (port, ends) = (source.port(), &ends);
            scope.spawn(move || {
                let (mut client, mut numbers) = (Client::connect(port), Numbers(number));
                while !ends.load(Relaxed) {
                    write_some(&mut client, &mut numbers);
                }
            });
        }
        replica.change(&format!("REPLICAOF 127.0.0.1 {}", source.port()));
        let deadline = Instant::now() + PATIENCE;
        let mut lines = vec!["SWAPDB 0 1", "SELECT 2", "FLUSHDB", "SWAPDB 1 2"];
        if !is_valkey(&mut client) {
            lines.push("FLUSHALL");
        }
        let mut is_ready = false;
        for line in lines.iter().cycle() {
            client.change(line);
            sleep(PAUSE);
            is_ready = replica.ask("INFO replication")[0].contains("master_link_status:up");
            if is_ready || Instant::now() > deadline {
                break;
            }
        }
        ends.store(true, Relaxed);
        is_ready
    });
    let log = valkey.log();
    assert!(is_ready, "the Valkey does not get ready: {log}");
    client.change("SELECT 0");
    client.change("SET last 1");
    replica.change("SELECT 0");
    let deadline = Instant::now() + PATIENCE;
    while replica.ask("GET last") != ["1"] {
        assert!(Instant::now() < deadline, "the last change does not come");
        sleep(PAUSE);
    }
    expect_same(&client.read_all(), &replica.read_all());
    let copies = valkey
        .log()
        .matches("PRIMARY <-> REPLICA sync started")
        .count();
    assert_eq!(copies, 1, "{}", valkey.log());
}
