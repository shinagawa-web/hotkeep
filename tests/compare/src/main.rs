use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{PathBuf, absolute};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs, process};

use Argument::{Key, Keys, Protocol, Text};

const SEQUENCES: u64 = 600;
const LENGTH: usize = 80;
const CONNECTIONS: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(3);
const SHORTEN_TIME: Duration = Duration::from_secs(20);
const SHOWN: usize = 20;
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";

const COMMANDS: [(usize, &[u8], &[Argument]); 17] = [
    (2, b"PING", &[]),
    (1, b"PING", &[Text]),
    (6, b"GET", &[Key]),
    (12, b"SET", &[Key, Text]),
    (4, b"DEL", &[Keys]),
    (1, b"HELLO", &[]),
    (2, b"HELLO", &[Protocol]),
    (2, b"ECHO", &[Text]),
    (4, b"EXISTS", &[Keys]),
    (4, b"MGET", &[Keys]),
    (6, b"INCR", &[Key]),
    (6, b"DECR", &[Key]),
    (1, b"UNKNOWN", &[Keys]),
    (1, b"GETS", &[Key, Text]),
    (1, b"", &[Text]),
    (1, b"line\r\nbreak", &[Text, Text]),
    (1, b"\xff\0x", &[Text]),
];

const KNOWN_DIFFERENCES: [KnownDifference; 1] = [KnownDifference {
    command: "HELLO",
    reason: "each server describes itself, only the protocol must be the same",
    is_expected: |valkey, hotkeep| {
        let version = protocol(valkey);
        version.is_some() && version == protocol(hotkeep)
    },
}];

const KEYS: [&[u8]; 8] = [
    b"",
    b"a",
    b"A",
    b"b",
    b"key",
    b"two words",
    b"\xff\0",
    b"\r\n",
];
const PROTOCOLS: [&[u8]; 9] = [b"2", b"3", b"3", b"3", b"1", b"4", b"03", b"", b"three"];
const TEXTS: [&[u8]; 26] = [
    b"",
    b"text",
    b"two words",
    b"\xff\xfe\0\x80",
    b"a\r\nb",
    b"\n",
    &[b'x'; 200],
    b"0",
    b"1",
    b"-1",
    b"-0",
    b"+1",
    b"01",
    b"-01",
    b" 1",
    b"1 ",
    b"1\n",
    b"1.0",
    b"9223372036854775806",
    b"9223372036854775807",
    b"9223372036854775808",
    b"-9223372036854775807",
    b"-9223372036854775808",
    b"-9223372036854775809",
    b"+9223372036854775807",
    b"09223372036854775807",
];

#[derive(Clone, Copy)]
enum Argument {
    Key,
    Keys,
    Protocol,
    Text,
}

struct KnownDifference {
    command: &'static str,
    reason: &'static str,
    is_expected: fn(&[u8], &[u8]) -> bool,
}

struct Random(u64);

#[derive(Clone)]
struct Step {
    connection: usize,
    with_last: bool,
    words: Vec<Vec<u8>>,
}

struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
}

struct Difference {
    position: usize,
    valkey: String,
    hotkeep: String,
}

impl Random {
    fn new(seed: u64) -> Random {
        Random((seed + 1).wrapping_mul(0x9e3779b97f4a7c15))
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

impl Server {
    fn start(variable: &str) -> io::Result<Server> {
        let binary = env::var_os(variable)
            .ok_or_else(|| io::Error::other(format!("{variable} is not set")))?;
        let dir = env::temp_dir().join(format!("compare-{}-{variable}", process::id()));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        fs::create_dir(&dir)?;
        let child = Command::new(absolute(binary)?)
            .args(["--port", &port.to_string()])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .inspect_err(|_| drop(fs::remove_dir(&dir)))?;
        let server = Server { child, port, dir };
        let deadline = Instant::now() + TIMEOUT;
        while let Err(error) = server.ping() {
            if Instant::now() > deadline {
                let text = format!("{variable} does not answer: {error}");
                return Err(io::Error::other(text));
            }
            sleep(Duration::from_millis(10));
        }
        Ok(server)
    }

    fn connect(&self) -> io::Result<BufReader<TcpStream>> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        Ok(BufReader::new(stream))
    }

    fn ping(&self) -> io::Result<()> {
        let mut connection = self.connect()?;
        connection.get_mut().write_all(PING)?;
        read_reply(&mut connection, &mut Vec::new())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn read_reply(input: &mut impl BufRead, reply: &mut Vec<u8>) -> io::Result<()> {
    let start = reply.len();
    input.read_until(b'\n', reply)?;
    let line = reply[start..].strip_suffix(b"\r\n");
    let line = line.ok_or(ErrorKind::UnexpectedEof)?;
    let (kind, rest) = line.split_first().ok_or(ErrorKind::InvalidData)?;
    if b"+-:_,#(".contains(kind) {
        return Ok(());
    }
    let count = str::from_utf8(rest).ok().and_then(|text| text.parse().ok());
    let count: i64 = count.ok_or(ErrorKind::InvalidData)?;
    let parts = match kind {
        b'$' | b'!' | b'=' if count < 0 => 0,
        b'$' | b'!' | b'=' => {
            let length = count as u64 + 2;
            if input.take(length).read_to_end(reply)? as u64 != length {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            0
        }
        b'*' | b'~' | b'>' => count,
        b'%' => count * 2,
        b'|' => count * 2 + 1,
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    (0..parts).try_for_each(|_| read_reply(input, reply))
}

fn protocol(reply: &[u8]) -> Option<&[u8]> {
    let name = b"$5\r\nproto\r\n:";
    let place = reply.windows(name.len()).position(|part| part == name)?;
    reply[place + name.len()..]
        .split(|byte| *byte == b'\r')
        .next()
}

fn request(words: &[Vec<u8>]) -> Vec<u8> {
    let mut request = format!("*{}\r\n", words.len()).into_bytes();
    for word in words {
        request.extend(format!("${}\r\n", word.len()).into_bytes());
        request.extend(word);
        request.extend(b"\r\n");
    }
    request
}

fn any_words(random: &mut Random) -> Vec<Vec<u8>> {
    let weighted = COMMANDS.iter().flat_map(|command| vec![command; command.0]);
    let (_, name, arguments) = random.pick(&weighted.collect::<Vec<_>>());
    let mut name = name.to_vec();
    match random.below(4) {
        0 => name.make_ascii_lowercase(),
        1 => {
            for byte in &mut name {
                if random.below(2) == 0 {
                    byte.make_ascii_lowercase();
                }
            }
        }
        _ => {}
    }
    let mut words = vec![name];
    for argument in *arguments {
        match argument {
            Key => words.push(random.pick(&KEYS).to_vec()),
            Keys => {
                for _ in 0..1 + random.below(4) {
                    words.push(random.pick(&KEYS).to_vec());
                }
            }
            Protocol => words.push(random.pick(&PROTOCOLS).to_vec()),
            Text => words.push(random.pick(&TEXTS).to_vec()),
        }
    }
    match random.below(16) {
        0 => words.truncate(1 + random.below(words.len())),
        1 => {
            for _ in 0..1 + random.below(2) {
                words.push(random.pick(&TEXTS).to_vec());
            }
        }
        _ => {}
    }
    words
}

fn any_steps(random: &mut Random) -> Vec<Step> {
    let mut steps = Vec::new();
    for connection in 1..CONNECTIONS {
        if random.below(2) == 0 {
            steps.push(Step {
                connection,
                with_last: false,
                words: vec![b"HELLO".to_vec(), b"3".to_vec()],
            });
        }
    }
    let mut connection = 0;
    for _ in 0..LENGTH {
        let with_last = random.below(5) == 0;
        if !with_last {
            connection = random.below(CONNECTIONS);
        }
        steps.push(Step {
            connection,
            with_last,
            words: any_words(random),
        });
    }
    for (place, key) in KEYS.iter().enumerate() {
        steps.push(Step {
            connection: place % CONNECTIONS,
            with_last: false,
            words: vec![b"GET".to_vec(), key.to_vec()],
        });
    }
    steps
}

fn is_same(words: &[Vec<u8>], valkey: &[u8], hotkeep: &[u8]) -> bool {
    valkey == hotkeep
        || KNOWN_DIFFERENCES.iter().any(|known| {
            words[0].eq_ignore_ascii_case(known.command.as_bytes())
                && (known.is_expected)(valkey, hotkeep)
        })
}

fn shown(result: &io::Result<()>, reply: &[u8]) -> String {
    let reply = reply.escape_ascii();
    match result {
        Ok(()) => format!("\"{reply}\""),
        Err(error) => format!("\"{reply}\", then {error}"),
    }
}

fn compare(servers: &[Server; 2], steps: &[Step]) -> io::Result<Option<Difference>> {
    let mut delete = vec![b"DEL".to_vec()];
    delete.extend(KEYS.map(<[u8]>::to_vec));
    let mut connections = Vec::new();
    for server in servers {
        let mut connection = server.connect()?;
        connection.get_mut().write_all(&request(&delete))?;
        read_reply(&mut connection, &mut Vec::new())?;
        let opened: io::Result<Vec<_>> = (0..CONNECTIONS).map(|_| server.connect()).collect();
        connections.push(opened?);
    }
    let mut position = 0;
    let groups = steps.chunk_by(|a, b| b.with_last && a.connection == b.connection);
    for group in groups {
        let requests: Vec<u8> = group.iter().flat_map(|step| request(&step.words)).collect();
        for server in &mut connections {
            let _ = server[group[0].connection].get_mut().write_all(&requests);
        }
        for step in group {
            let [valkey, hotkeep] = [0, 1].map(|server| {
                let mut reply = Vec::new();
                let input = &mut connections[server][step.connection];
                (read_reply(input, &mut reply), reply)
            });
            let complete = valkey.0.is_ok() && hotkeep.0.is_ok();
            if !complete || !is_same(&step.words, &valkey.1, &hotkeep.1) {
                return Ok(Some(Difference {
                    position,
                    valkey: shown(&valkey.0, &valkey.1),
                    hotkeep: shown(&hotkeep.0, &hotkeep.1),
                }));
            }
            position += 1;
        }
    }
    Ok(None)
}

fn shorten(
    servers: &[Server; 2],
    steps: &mut Vec<Step>,
    mut difference: Difference,
) -> io::Result<Difference> {
    let deadline = Instant::now() + SHORTEN_TIME;
    steps.truncate(difference.position + 1);
    let mut place = steps.len();
    while place > 0 && Instant::now() < deadline {
        place -= 1;
        let mut fewer = steps.clone();
        fewer.remove(place);
        if let Some(found) = compare(servers, &fewer)? {
            fewer.truncate(found.position + 1);
            place = fewer.len().min(place);
            *steps = fewer;
            difference = found;
        }
    }
    Ok(difference)
}

fn report(seed: u64, steps: &[Step], difference: &Difference) {
    println!("the replies differ in the sequence with seed {seed}:");
    for step in &steps[steps.len().saturating_sub(SHOWN)..] {
        let words = step.words.iter();
        let words: Vec<_> = words
            .map(|word| format!("\"{}\"", word.escape_ascii()))
            .collect();
        let with_last = if step.with_last { " with the last" } else { "" };
        println!(
            "  connection {}{with_last}: {}",
            step.connection,
            words.join(" ")
        );
    }
    println!("valkey:  {}", difference.valkey);
    println!("hotkeep: {}", difference.hotkeep);
}

fn main() -> io::Result<ExitCode> {
    let start = Instant::now();
    let servers = [Server::start("VALKEY_BIN")?, Server::start("HOTKEEP_BIN")?];
    let mut commands = 0;
    for seed in 0..SEQUENCES {
        let mut steps = any_steps(&mut Random::new(seed));
        if let Some(difference) = compare(&servers, &steps)? {
            let difference = shorten(&servers, &mut steps, difference)?;
            report(seed, &steps, &difference);
            return Ok(ExitCode::FAILURE);
        }
        commands += steps.len();
    }
    for known in KNOWN_DIFFERENCES {
        println!("known difference in {}: {}", known.command, known.reason);
    }
    println!(
        "{SEQUENCES} sequences with {commands} commands gave the same replies in {:.1} seconds",
        start.elapsed().as_secs_f64()
    );
    Ok(ExitCode::SUCCESS)
}
