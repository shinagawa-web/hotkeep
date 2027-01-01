//! Writes with many clients while replicas are paused, killed and led away, and then compares
//! every key of the primary with the replicas. Runs on Valkey too, to show that the check is right.

use crate::{
    PATH_NAMES, PING, Random, any_commands, is_one_of, number, read_reply, request, sort_fields,
    split_lines, split_replies,
};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{PathBuf, absolute};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use std::{env, fs, process};

const WRITERS: u64 = 8;
const DATABASES: usize = 16;
const LOAD_TIME: Duration = Duration::from_secs(4);
const DISTURBED_TIME: Duration = Duration::from_millis(2500);
const PATIENCE: Duration = Duration::from_secs(20);
const SHORT_PATIENCE: Duration = Duration::from_secs(2);
const KEPT_COMMANDS: usize = 20_000;
const SHOWN_KEYS: usize = 3;
const SHOWN_COMMANDS: usize = 12;
const SHOWN_LENGTH: usize = 240;
const LEAST_ARGUMENT: i64 = -1000;
const LARGE_ARGUMENT: i64 = 1_000_000;
const PAST_EVERY_STRING: i64 = 1 << 32;
const SCRIPT_CALLS: [&str; 6] = [
    "EVAL",
    "EVAL_RO",
    "EVALSHA",
    "EVALSHA_RO",
    "FCALL",
    "FCALL_RO",
];
const LIMIT: &str = "8mb";
const SCRIPT: &str = "redis.call('INCR', KEYS[1]) return redis.call('RPUSH', KEYS[2], ARGV[1])";

type Words = Vec<Vec<u8>>;
type Connection = BufReader<TcpStream>;
type Data = BTreeMap<(usize, Vec<u8>), Vec<u8>>;
type Written = VecDeque<(Duration, Words)>;

struct Server {
    child: Child,
    binary: PathBuf,
    port: u16,
    dir: PathBuf,
    limit: Option<&'static str>,
}

struct Round {
    has_limit: bool,
    is_disturbed: bool,
    is_chain: bool,
}

fn words(line: &str) -> Words {
    line.split(' ').map(|word| word.into()).collect()
}

fn shown_words(words: &[Vec<u8>]) -> String {
    let words = words.iter().map(|word| {
        let start = &word[..word.len().min(SHOWN_LENGTH)];
        start.escape_ascii().to_string()
    });
    words.collect::<Vec<_>>().join(" ")
}

/// Says which server and which question an error is about.
fn explain(connection: &Connection, words: &[Vec<u8>], error: io::Error) -> io::Error {
    let address = connection.get_ref().peer_addr();
    let port = address.map_or(0, |address| address.port());
    let words = shown_words(words);
    io::Error::new(
        error.kind(),
        format!("port {port}, question \"{words}\": {error}"),
    )
}

fn ask(connection: &mut Connection, words: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    let mut reply = Vec::new();
    let written = connection.get_mut().write_all(&request(words));
    let answered = written.and_then(|()| read_reply(connection, &mut reply));
    answered.map_err(|error| explain(connection, words, error))?;
    Ok(reply)
}

fn ask_line(connection: &mut Connection, line: &str) -> io::Result<Vec<u8>> {
    ask(connection, &words(line))
}

impl Server {
    fn start(binary: &PathBuf, name: &str, limit: Option<&'static str>) -> io::Result<Server> {
        let dir = env::temp_dir().join(format!("replicas-{}-{name}", process::id()));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir)?;
        let server = Server {
            child: Server::spawn(binary, port, &dir, limit)?,
            binary: binary.clone(),
            port,
            dir,
            limit,
        };
        server.wait_until_it_answers()?;
        Ok(server)
    }

    fn spawn(binary: &PathBuf, port: u16, dir: &PathBuf, limit: Option<&str>) -> io::Result<Child> {
        let mut command = Command::new(binary);
        if let Some(limit) = limit {
            command.env("MAX_MEMORY", limit);
        }
        command
            .args(["--port", &port.to_string()])
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
    }

    fn connect(&self) -> io::Result<Connection> {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        stream.set_nodelay(true)?;
        Ok(BufReader::new(stream))
    }

    fn wait_until_it_answers(&self) -> io::Result<()> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let answered = self.connect().and_then(|mut connection| {
                connection.get_mut().write_all(PING)?;
                read_reply(&mut connection, &mut Vec::new())
            });
            if answered.is_ok() || Instant::now() > deadline {
                return answered;
            }
            sleep(Duration::from_millis(10));
        }
    }

    fn start_again(&mut self) -> io::Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        self.child = Server::spawn(&self.binary, self.port, &self.dir, self.limit)?;
        self.wait_until_it_answers()
    }

    fn signal(&self, name: &str) -> io::Result<()> {
        let line = format!("kill -{name} {}", self.child.id());
        let status = Command::new("sh").args(["-c", &line]).status()?;
        status.success().then_some(()).ok_or(io::Error::other(line))
    }

    fn follow(&self, port: u16) -> io::Result<()> {
        ask_line(&mut self.connect()?, &format!("REPLICAOF 127.0.0.1 {port}")).map(drop)
    }

    /// Shows what the server does: its clients if it answers, and the threads and their stacks.
    fn show_state(&self) {
        let number = self.child.id();
        println!(
            "{}, port {}, process {number}:",
            self.dir.display(),
            self.port
        );
        for line in ["CLIENT LIST", "INFO"] {
            match self.ask_soon(line) {
                Ok(reply) => println!("{line}: {}", String::from_utf8_lossy(&reply)),
                Err(error) => println!("{line}: {error}"),
            }
        }
        let threads = format!(
            "for task in /proc/{number}/task/*; do \
            echo \"$task $(cat $task/comm) $(grep State $task/status) $(cat $task/wchan)\"; done; \
            ! command -v gdb || timeout 20 gdb -p {number} -batch -ex 'thread apply all bt'"
        );
        match Command::new("sh").args(["-c", &threads]).output() {
            Ok(output) => println!("{}", String::from_utf8_lossy(&output.stdout)),
            Err(error) => println!("no threads: {error}"),
        }
    }

    fn ask_soon(&self, line: &str) -> io::Result<Vec<u8>> {
        let mut connection = self.connect()?;
        connection
            .get_ref()
            .set_read_timeout(Some(SHORT_PATIENCE))?;
        ask_line(&mut connection, line)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Keys that expire soon, large values that fill the memory, and scripts.
fn any_load(random: &mut Random) -> Words {
    let key = format!("load:{}", random.below(4000));
    let time = 1 + random.below(400);
    let length = 1 + random.below(8000);
    let item = random.below(1000);
    match random.below(12) {
        0..4 => [words(&format!("SET {key}")), vec![vec![b'x'; length]]].concat(),
        4 => words(&format!("SET {key} {item} PX {time}")),
        5 => words(&format!("PEXPIRE {key} {time}")),
        6 => words(&format!(
            "HSET hash:{} f{item} {length} g {item}",
            random.below(20)
        )),
        7 => {
            let hash = random.below(20);
            words(&format!("HPEXPIRE hash:{hash} {time} FIELDS 2 f{item} g"))
        }
        8 => {
            let mut line = words("EVAL script 2 counter events");
            line[1] = SCRIPT.into();
            line.push(item.to_string().into());
            line
        }
        9 => words(&format!("LTRIM events -{item} -1")),
        10 => words(&format!("SADD set:{} {item} {length}", random.below(20))),
        _ => words(&format!("ZADD sorted:{} {length} {item}", random.below(20))),
    }
}

fn whole_number(word: &[u8]) -> Option<i64> {
    str::from_utf8(word).ok()?.parse().ok()
}

/// A script gets the arguments that another writer has made for another script of the same name,
/// so each of them can become the count of HRANDFIELD, SRANDMEMBER or ZRANDMEMBER. Valkey
/// answers nobody else while it writes 9223372036854775807 fields.
fn may_never_end(words: &Words) -> bool {
    let is_far_below =
        |word: &Vec<u8>| whole_number(word).is_some_and(|number| number < LEAST_ARGUMENT);
    is_one_of(words, &SCRIPT_CALLS) && words.iter().any(is_far_below)
}

/// For the same reason the seconds of a SETEX can become the offset of a SETRANGE or SETBIT,
/// which makes a string of up to 512 MB in each server. Later times are as good for SETEX,
/// and no string can have such an offset.
fn keep_strings_short(words: &mut Words) {
    if !is_one_of(words, &SCRIPT_CALLS) {
        return;
    }
    for word in words {
        if let Some(number @ LARGE_ARGUMENT..PAST_EVERY_STRING) = whole_number(word) {
            *word = (number + PAST_EVERY_STRING).to_string().into();
        }
    }
}

fn any_writes(random: &mut Random) -> Vec<Words> {
    if random.below(2) == 0 {
        return vec![any_load(random)];
    }
    let changes_connection = |words: &Words| {
        is_one_of(
            words,
            &[
                "HELLO", "CLIENT", "RESET", "QUIT", "AUTH", "ACL", "INFO", "MEMORY",
            ],
        )
    };
    let mut commands = Vec::from(any_commands(random));
    commands.retain(|words| {
        let is_rare = is_one_of(words, &["FLUSHALL", "FLUSHDB", "SWAPDB"]);
        !changes_connection(words) && !may_never_end(words) && (!is_rare || random.below(20) == 0)
    });
    commands.iter_mut().for_each(keep_strings_short);
    commands
}

fn write(server: &Server, seed: u64, start: Instant, stop: &AtomicBool) -> io::Result<Written> {
    let mut random = Random::new(seed);
    let mut connection = server.connect()?;
    let mut written = Written::new();
    while !stop.load(Relaxed) {
        let mut commands = Vec::new();
        for _ in 0..1 + random.below(10) {
            commands.extend(any_writes(&mut random));
        }
        let requests: Vec<u8> = commands.iter().flat_map(|words| request(words)).collect();
        connection.get_mut().write_all(&requests)?;
        for mut words in commands {
            read_reply(&mut connection, &mut Vec::new())
                .map_err(|error| explain(&connection, &words, error))?;
            words.iter_mut().for_each(|word| word.truncate(40));
            written.push_back((start.elapsed(), words));
        }
        while written.len() > KEPT_COMMANDS {
            written.pop_front();
        }
    }
    Ok(written)
}

fn disturb(
    replicas: &mut [Server; 2],
    followed: [u16; 2],
    random: &mut Random,
    start: Instant,
) -> io::Result<Vec<String>> {
    let mut events = Vec::new();
    while start.elapsed() < DISTURBED_TIME {
        sleep(Duration::from_millis(100 + random.below(500) as u64));
        let number = random.below(2);
        let replica = &mut replicas[number];
        let pause = Duration::from_millis(random.below(400) as u64);
        let event = match random.below(3) {
            0 => {
                replica.signal("STOP")?;
                sleep(pause);
                replica.signal("CONT")?;
                "was paused"
            }
            1 => {
                replica.start_again()?;
                replica.follow(followed[number])?;
                "was killed and started again"
            }
            _ => {
                let mut connection = replica.connect()?;
                ask_line(&mut connection, "REPLICAOF NO ONE")?;
                for line in [
                    "SET stray 1",
                    "DEL counter",
                    "RPUSH events stray",
                    "SADD #2 stray",
                ] {
                    ask_line(&mut connection, line)?;
                }
                sleep(pause);
                replica.follow(followed[number])?;
                "followed nobody and was written to"
            }
        };
        events.push(format!(
            "{:.3} s: replica {number} {event}",
            start.elapsed().as_secs_f64()
        ));
    }
    Ok(events)
}

fn sorted(reply: Vec<u8>, parts: usize) -> Vec<u8> {
    match sort_fields(&reply, parts) {
        Some((start, fields)) => [start, &fields.concat()].concat(),
        None => reply,
    }
}

fn read_text(reply: &[u8]) -> Vec<u8> {
    let start = reply
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    reply[start..]
        .strip_suffix(b"\r\n")
        .unwrap_or_default()
        .into()
}

/// The times since the last delivery differ from server to server, and Valkey does not tell
/// its replicas about a delivery that only repeats what a consumer has already.
fn without_deliveries(reply: &[u8]) -> Vec<u8> {
    let mut lines = split_lines(reply);
    lines.retain(|line| !line.starts_with(b":"));
    lines.join(&b'\n')
}

fn read_stream(connection: &mut Connection, key: &[u8]) -> io::Result<Vec<u8>> {
    let mut value = Vec::new();
    for (line, place) in [("XRANGE key - +", 1), ("XINFO GROUPS key", 2)] {
        let mut words = words(line);
        words[place] = key.into();
        let reply = ask(connection, &words)?;
        let mut lines = split_lines(&reply);
        // Valkey does not tell its replicas about consumers that XCLAIM and XAUTOCLAIM create.
        while let Some(place) = lines.iter().position(|line| line == b"consumers\r") {
            lines.drain(place..place + 2);
        }
        value.extend(lines.join(&b'\n'));
    }
    let mut about = words("XINFO STREAM key");
    about[2] = key.into();
    let about = ask(connection, &about)?;
    let lines = split_lines(&about);
    for (name, count) in [
        ("last-generated-id", 2),
        ("max-deleted-entry-id", 2),
        ("entries-added", 1),
    ] {
        let place = lines
            .iter()
            .position(|line| line.trim_ascii_end() == name.as_bytes());
        let place = place.unwrap_or(lines.len());
        lines
            .iter()
            .skip(place)
            .take(count + 1)
            .for_each(|line| value.extend(*line));
    }
    for group in ["1", "2", "3"] {
        let mut words = words(&format!("XPENDING key {group} - + 10000"));
        words[1] = key.into();
        value.extend(without_deliveries(&ask(connection, &words)?));
    }
    Ok(value)
}

fn read_value(connection: &mut Connection, key: &[u8]) -> io::Result<Vec<u8>> {
    let mut read = |line: &str| {
        let mut words = words(line);
        words[1] = key.into();
        ask(connection, &words)
    };
    let kind = read("TYPE key")?;
    let mut value = [kind.clone(), read("PEXPIRETIME key")?].concat();
    match kind.as_slice() {
        b"+string\r\n" => value.extend(read("GET key")?),
        b"+list\r\n" => value.extend(read("LRANGE key 0 -1")?),
        b"+set\r\n" => value.extend(sorted(read("SMEMBERS key")?, 1)),
        b"+zset\r\n" => value.extend(read("ZRANGE key 0 -1 WITHSCORES")?),
        b"+hash\r\n" => {
            let reply = sorted(read("HGETALL key")?, 2);
            let fields = sort_fields(&reply, 2).map_or(Vec::new(), |(_, fields)| fields);
            value.extend(&reply);
            let mut words = words(&format!("HPEXPIRETIME key FIELDS {}", fields.len()));
            words[1] = key.into();
            for field in &fields {
                let mut name = Vec::new();
                read_reply(&mut &field[..], &mut name)?;
                words.push(read_text(&name));
            }
            value.extend(ask(connection, &words)?);
        }
        b"+stream\r\n" => value.extend(read_stream(connection, key)?),
        b"+pathhash\r\n" => {
            value.extend(read("PHPATHCOUNT key")?);
            for path in PATH_NAMES {
                let words = [b"PHGETALL", key, path].map(<[u8]>::to_vec);
                value.extend(sorted(ask(connection, &words)?, 2));
            }
        }
        _ => {}
    }
    Ok(value)
}

fn read_all(server: &Server) -> io::Result<Data> {
    let mut connection = server.connect()?;
    let mut data = Data::new();
    for database in 0..DATABASES {
        ask_line(&mut connection, &format!("SELECT {database}"))?;
        let reply = ask_line(&mut connection, "KEYS *")?;
        let count = split_lines(&reply)[0].trim_ascii_end();
        let count = str::from_utf8(&count[1..])
            .ok()
            .and_then(|text| text.parse().ok());
        let keys = count.and_then(|count| split_replies(&reply, count));
        for key in keys.ok_or_else(|| io::Error::other("no list of keys"))? {
            let key = read_text(&key);
            let value = read_value(&mut connection, &key)?;
            data.insert((database, key), value);
        }
    }
    Ok(data)
}

fn shown(value: Option<&Vec<u8>>, start: usize) -> String {
    let Some(value) = value else {
        return "nothing".into();
    };
    let start = start.saturating_sub(SHOWN_LENGTH / 2);
    let part: Vec<_> = value
        .iter()
        .skip(start)
        .take(SHOWN_LENGTH)
        .copied()
        .collect();
    let kind = split_lines(value)[0].trim_ascii_end().escape_ascii();
    format!("{kind} from byte {start}: \"{}\"", part.escape_ascii())
}

fn report(number: usize, primary: &Data, replica: &Data, written: &[Written]) {
    let keys = primary
        .keys()
        .chain(replica.keys().filter(|key| !primary.contains_key(*key)));
    let other: Vec<_> = keys
        .filter(|key| primary.get(*key) != replica.get(*key))
        .collect();
    println!(
        "replica {number}: {} of {} keys differ",
        other.len(),
        primary.len()
    );
    for key in other.iter().take(SHOWN_KEYS) {
        println!("  database {}, key \"{}\"", key.0, key.1.escape_ascii());
        let [ours, theirs] = [primary.get(*key), replica.get(*key)];
        let pairs = ours.into_iter().flatten().zip(theirs.into_iter().flatten());
        let start = pairs.take_while(|(ours, theirs)| ours == theirs).count();
        println!("    primary: {}", shown(ours, start));
        println!("    replica: {}", shown(theirs, start));
        let uses = written.iter().enumerate().flat_map(|(writer, written)| {
            let written = written
                .iter()
                .filter(|(_, words)| words[1..].contains(&key.1));
            written.map(move |(time, words)| (*time, writer, words))
        });
        let mut uses: Vec<_> = uses.collect();
        uses.sort();
        for (time, writer, words) in &uses[uses.len().saturating_sub(SHOWN_COMMANDS)..] {
            let words: Vec<_> = words
                .iter()
                .map(|word| word.escape_ascii().to_string())
                .collect();
            println!(
                "    {:.3} s, writer {writer}: {}",
                time.as_secs_f64(),
                words.join(" ")
            );
        }
    }
}

fn play(binary: &PathBuf, seed: u64) -> io::Result<bool> {
    let round = Round {
        has_limit: seed % 2 == 1,
        is_disturbed: seed / 2 % 2 == 1,
        is_chain: seed / 4 % 2 == 1,
    };
    let limit = round.has_limit.then_some(LIMIT);
    let primary = Server::start(binary, "primary", limit)?;
    let mut replicas = [
        Server::start(binary, "first", limit)?,
        Server::start(binary, "second", limit)?,
    ];
    let followed = [
        primary.port,
        if round.is_chain {
            replicas[0].port
        } else {
            primary.port
        },
    ];
    let result = play_on(&primary, &mut replicas, followed, &round, seed);
    if let Err(error) = &result {
        println!("seed {seed}: {error}");
        primary.show_state();
        replicas.iter().for_each(Server::show_state);
    }
    result
}

fn play_on(
    primary: &Server,
    replicas: &mut [Server; 2],
    followed: [u16; 2],
    round: &Round,
    seed: u64,
) -> io::Result<bool> {
    for (replica, port) in replicas.iter().zip(followed) {
        replica.follow(port)?;
    }
    let (start, stop) = (Instant::now(), AtomicBool::new(false));
    let (written, events) = scope(|scope| {
        let stop = &stop;
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| scope.spawn(move || write(primary, seed * WRITERS + writer, start, stop)))
            .collect();
        let events = if round.is_disturbed {
            disturb(replicas, followed, &mut Random::new(seed), start)
        } else {
            Ok(Vec::new())
        };
        sleep(LOAD_TIME.saturating_sub(start.elapsed()));
        stop.store(true, Relaxed);
        let written: io::Result<Vec<_>> = writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect();
        (written, events)
    });
    let (written, events) = (written?, events?);
    let mut deadline = Instant::now() + PATIENCE;
    let mut is_same = true;
    for (number, replica) in replicas.iter().enumerate() {
        loop {
            let [ours, theirs] = [read_all(primary)?, read_all(replica)?];
            if ours == theirs {
                break;
            }
            if Instant::now() > deadline {
                println!(
                    "seed {seed}, memory limit: {}, replica follows replica: {}",
                    round.has_limit, round.is_chain
                );
                events.iter().for_each(|event| println!("  {event}"));
                report(number, &ours, &theirs, &written);
                let about = ask_line(&mut replica.connect()?, "INFO replication")?;
                println!("{}", String::from_utf8_lossy(&about));
                is_same = false;
                deadline += Duration::from_secs(5);
                break;
            }
            sleep(Duration::from_millis(200));
        }
    }
    let count: usize = written.iter().map(VecDeque::len).sum();
    let keys = read_all(primary)?.len();
    let result = if is_same { "same" } else { "DIFFERENT" };
    println!(
        "seed {seed}: {result}, {count} commands kept, {keys} keys left, {} disturbances, {:.1} s",
        events.len(),
        start.elapsed().as_secs_f64()
    );
    Ok(is_same)
}

pub fn main() -> io::Result<ExitCode> {
    let first = number("FIRST_SEED", 0)?;
    let most_differences = number("MOST_DIFFERENCES", 1)?;
    let mut code = ExitCode::SUCCESS;
    for (variable, rounds) in [("VALKEY_BIN", 8), ("HOTKEEP_BIN", number("ROUNDS", 16)?)] {
        let binary = env::var_os(variable).ok_or(io::Error::other(variable))?;
        let binary = absolute(binary)?;
        println!("{variable}:");
        let mut differences = 0;
        for seed in first..first + rounds {
            differences += u64::from(!play(&binary, seed)?);
            if differences == most_differences {
                break;
            }
        }
        if differences > 0 {
            code = ExitCode::FAILURE;
        }
    }
    Ok(code)
}
