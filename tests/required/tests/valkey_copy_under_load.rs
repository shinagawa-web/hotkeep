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
const CLIENTS: u64 = 4;
const TOGETHER: usize = 50;
const KINDS: u64 = 18;
const KEYS: u64 = 300;
const MOST_COPIES: usize = 3;
const FILL: &str = "for i = 1, 40000 do redis.call('SET', 'kept:' .. i, string.rep('x', 200)) end \
    return redis.status_reply('OK')";
const MOVE: &str = "if redis.call('EXISTS', KEYS[1]) == 0 then return 0 end \
    return redis.call('RENAME', KEYS[1], KEYS[2])";
const SCRIPT: &str = "redis.call('SET', KEYS[1], ARGV[1]) \
    redis.call('COPY', KEYS[1], KEYS[2], 'REPLACE') \
    return redis.call('RPUSH', KEYS[3], ARGV[1])";
const SUM: &str = "local keys, sum = redis.call('KEYS', '*'), '' \
    table.sort(keys) \
    for _, key in ipairs(keys) do \
        local kind, value = redis.call('TYPE', key).ok, nil \
        if key:find('^count') then value = {redis.call('PFCOUNT', key)} \
        elseif kind == 'string' then value = {redis.call('GET', key)} \
        elseif kind == 'list' then value = redis.call('LRANGE', key, 0, -1) \
        elseif kind == 'set' then value = redis.call('SMEMBERS', key) table.sort(value) \
        else value = redis.call('ZRANGE', key, 0, -1, 'WITHSCORES') end \
        local parts = {sum, key, kind, redis.call('PEXPIRETIME', key), unpack(value)} \
        sum = redis.sha1hex(table.concat(parts, ' ')) \
    end \
    return #keys .. ' ' .. sum";

// The server of the other tests may be a hotkeep, so the Valkey is found on its own.
struct Valkey {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Valkey {
    fn start() -> Option<Valkey> {
        let port = free_port().unwrap();
        let dir = env::temp_dir().join(format!("valkey-under-load-{port}"));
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

    fn count_copies(&self) -> usize {
        self.log()
            .matches("PRIMARY <-> REPLICA sync started")
            .count()
    }
}

impl Drop for Valkey {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Client(BufReader<TcpStream>);

impl Client {
    fn connect(port: u16) -> Client {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
                stream.set_read_timeout(Some(PATIENCE)).unwrap();
                return Client(BufReader::new(stream));
            }
            assert!(Instant::now() < deadline, "no server on port {port}");
            sleep(PAUSE);
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.0.get_mut().write_all(bytes).unwrap();
    }

    fn read(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        assert!(line.ends_with("\r\n"), "closed after {line:?}");
        let length = line[1..].trim_end().parse().unwrap_or(-1);
        if line.starts_with('$') && length >= 0 {
            let mut text = vec![0; length as usize + 2];
            self.0.read_exact(&mut text).unwrap();
            return String::from_utf8(text).unwrap().trim_end().into();
        }
        if line.starts_with('*') {
            return (0..length).map(|_| self.read() + " ").collect();
        }
        line.trim_end().into()
    }

    fn ask(&mut self, words: &[&str]) -> String {
        let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
        self.send(&request(&words));
        self.read()
    }

    fn change(&mut self, commands: &[Vec<String>]) {
        let mut bytes = Vec::new();
        for command in commands {
            let words: Vec<_> = command.iter().map(|word| word.as_bytes()).collect();
            bytes.extend(request(&words));
        }
        self.send(&bytes);
        for command in commands {
            let reply = self.read();
            assert!(!reply.starts_with('-'), "{command:?}: {reply}");
        }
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

fn make_command(numbers: &mut Numbers) -> Vec<String> {
    let kind = numbers.next(KINDS);
    let mut key = |kind: &str| format!("{kind}:{}", numbers.next(KEYS));
    let line = match kind {
        0 => format!("SET {} {}", key("text"), key("value")),
        1 => format!("COPY {} {} REPLACE", key("text"), key("copy")),
        2 => {
            let (from, to) = (key("text"), key("text"));
            return ["EVAL", MOVE, "2", &from, &to].map(String::from).into();
        }
        3 => format!("MSET {} a {} b {} c", key("text"), key("text"), key("text")),
        4 => format!("DEL {} {} {}", key("text"), key("set"), key("list")),
        5 => format!("SADD {} {} {}", key("set"), key("a"), key("b")),
        6 => format!("SUNIONSTORE {} {} {}", key("set"), key("set"), key("set")),
        7 => format!("SMOVE {} {} {}", key("set"), key("other"), key("a")),
        8 => format!("RPUSH {} {}", key("list"), key("value")),
        9 => format!("LMOVE {} {} LEFT RIGHT", key("list"), key("list")),
        10 => format!("BITOP XOR {} {} {}", key("text"), key("text"), key("text")),
        11 => format!("MSETEX 2 {} a {} b EX 9999", key("text"), key("text")),
        12 => format!("PFADD {} {}", key("count"), key("value")),
        13 => format!("PFMERGE {} {} {}", key("count"), key("count"), key("count")),
        14 => format!("ZADD {} 1 {} 2 {}", key("sorted"), key("a"), key("b")),
        15 => format!(
            "ZUNIONSTORE {} 2 {} {}",
            key("sorted"),
            key("sorted"),
            key("sorted")
        ),
        16 => format!("LMPOP 2 {} {} LEFT COUNT 2", key("list"), key("list")),
        _ => {
            let keys = [key("text"), key("copy"), key("list")];
            let words = [
                &["EVAL", SCRIPT, "3"],
                &keys.each_ref().map(|key| &**key)[..],
                &["v"],
            ];
            return words.concat().into_iter().map(String::from).collect();
        }
    };
    line.split(' ').map(String::from).collect()
}

fn write_without_a_pause(port: u16, number: u64, ends: &AtomicBool) {
    let mut client = Client::connect(port);
    let mut numbers = Numbers(number + 1);
    while !ends.load(Relaxed) {
        let commands: Vec<_> = (0..TOGETHER).map(|_| make_command(&mut numbers)).collect();
        client.change(&commands);
    }
}

fn wait_for(what: &str, mut is_there: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !is_there() {
        if Instant::now() > deadline {
            eprintln!("{what} does not come");
            return false;
        }
        sleep(PAUSE);
    }
    true
}

#[test]
fn a_valkey_is_copied_once_while_clients_change_several_keys_at_a_time() {
    let Some(valkey) = Valkey::start() else {
        return;
    };
    let source = start_server();
    let mut client = Client::connect(source.port());
    assert_eq!(client.ask(&["EVAL", FILL, "0"]), "+OK");
    let mut replica = Client::connect(valkey.port);
    let ends = AtomicBool::new(false);
    let is_copied = scope(|scope| {
        for number in 0..CLIENTS {
            let (port, ends) = (source.port(), &ends);
            scope.spawn(move || write_without_a_pause(port, number, ends));
        }
        sleep(PAUSE);
        replica.ask(&["REPLICAOF", "127.0.0.1", &source.port().to_string()]);
        let is_copied = wait_for("the copy", || {
            let text = replica.ask(&["INFO", "replication"]);
            text.contains("master_link_status:up")
        });
        sleep(Duration::from_millis(300));
        ends.store(true, Relaxed);
        is_copied
    });
    let copies = valkey.count_copies();
    let shown = || format!("{}\n{}", source.log(), valkey.log());
    assert!(
        is_copied,
        "the copy does not end during the load: {}",
        shown()
    );
    assert!(
        (1..=MOST_COPIES).contains(&copies),
        "{copies} copies: {}",
        shown()
    );
    let is_same = wait_for("the same data", || {
        client.ask(&["EVAL", SUM, "0"]) == replica.ask(&["EVAL", SUM, "0"])
    });
    assert!(is_same, "{}", shown());
    assert!(!valkey.log().contains("WRONGTYPE"), "{}", shown());
}
