mod dumps;
mod values;

use std::env;
use std::io::{ErrorKind, Read, Result, Write};
use std::net::Shutdown;
use std::process::exit;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{request, server_reserved_memory, shared};
use values::restore_and_use;

const WORKERS: usize = 32;
const INPUT_LIMIT: usize = 256 * 1024;
const MEMORY_PER_BYTE: usize = 12;
const MEMORY_LIMIT: usize = WORKERS * INPUT_LIMIT * MEMORY_PER_BYTE;
const LINE_LIMIT: usize = 65536;
const MOST_VALUES: usize = 64;
const PAUSE: Duration = Duration::from_millis(1);
const CHECK_PAUSE: Duration = Duration::from_millis(100);
const BYTES: &[u8] = b"0123456789-+ \r\n*$x\0'\"\\\xff";
const NAMES: [&str; 8] = [
    "PING", "GET", "SET", "DEL", "HELLO", "POST", "Host:", "NONE",
];
const WORDS: [&str; 10] = [
    "",
    "a",
    "b",
    "key",
    "2",
    "3",
    "a\r\nb",
    "\"a b\"",
    "'\\'",
    "\"\\x4g\\n\"",
];
const NUMBERS: [&str; 16] = [
    "",
    "-0",
    "-1",
    "+1",
    "01",
    "1 ",
    "4",
    "1000",
    "1000000",
    "100000000",
    "536870912",
    "536870913",
    "2147483647",
    "2147483648",
    "9223372036854775807",
    "-9223372036854775809",
];
const PIECES: [&str; 12] = [
    "\r\n",
    "\n",
    "\r",
    "\r\r\n",
    "*",
    "$",
    "*1\r\n",
    "$4\r\nPING",
    "*0\r\n",
    "'",
    "\"\\x",
    "\0",
];
const LINE_STARTS: [&str; 5] = ["", "*", "*1\r\n$", "PING '", "PING \""];

struct Random(u64);

struct Run {
    seed: u64,
    values: AtomicUsize,
    inputs: Mutex<Vec<Vec<u8>>>,
    count: AtomicUsize,
    sent: AtomicUsize,
    memory_at_start: usize,
    most_memory: AtomicUsize,
}

impl Random {
    fn new(seed: u64, worker: usize) -> Random {
        let mixed = (seed ^ (worker as u64 + 1) << 48).wrapping_mul(0x9e3779b97f4a7c15);
        Random(mixed.max(1))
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

impl Run {
    fn fail(&self, problem: &str) -> ! {
        let inputs = self.inputs.lock().unwrap();
        for (worker, input) in inputs.iter().enumerate() {
            eprintln!(
                "last input of worker {worker}: \"{}\"",
                input.escape_ascii()
            );
        }
        eprintln!("{problem}; {}", shared().condition());
        eprintln!("repeat with FUZZ_SEED={}", self.seed);
        exit(1)
    }

    fn check_memory(&self) {
        let growth = server_reserved_memory().saturating_sub(self.memory_at_start);
        self.most_memory.fetch_max(growth, Ordering::Relaxed);
        if growth > MEMORY_LIMIT {
            self.fail(&format!(
                "the memory grew by {growth} bytes, more than {MEMORY_LIMIT}"
            ));
        }
    }

    fn check_log(&self) {
        if String::from_utf8_lossy(&shared().log()).contains("panicked at") {
            self.fail("a thread of the server panicked");
        }
    }
}

fn valid_request(random: &mut Random) -> Vec<u8> {
    let large = "x".repeat(random.below(5000));
    let mut words = vec![random.pick(&NAMES)];
    for _ in 0..random.below(4) {
        let large_word = random.below(50) == 0;
        words.push(if large_word {
            &large
        } else {
            random.pick(&WORDS)
        });
    }
    if random.below(3) == 0 {
        return format!("{}\r\n", words.join(" ")).into_bytes();
    }
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    request(&words)
}

fn false_number(random: &mut Random, input: &mut Vec<u8>) {
    let marks = (0..input.len()).filter(|&place| matches!(input[place], b'*' | b'$'));
    let marks: Vec<_> = marks.collect();
    if marks.is_empty() {
        return;
    }
    let start = random.pick(&marks) + 1;
    let digits = input[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit());
    let end = start + digits.count();
    input.splice(start..end, random.pick(&NUMBERS).bytes());
}

fn change(random: &mut Random, input: &mut Vec<u8>) {
    let place = random.below(input.len());
    match random.below(6) {
        0 => input[place] = random.pick(BYTES),
        1 => input[place] = random.below(256) as u8,
        2 => input.insert(place, random.pick(BYTES)),
        3 if input.len() > 1 => drop(input.remove(place)),
        4 => drop(input.splice(place..place, random.pick(&PIECES).bytes())),
        _ => false_number(random, input),
    }
}

fn long_line(random: &mut Random) -> Vec<u8> {
    let mut line = random.pick(&LINE_STARTS).as_bytes().to_vec();
    let length = LINE_LIMIT - 8 + random.below(16);
    line.resize(line.len() + length, random.pick(b"1a \\"));
    line.extend(random.pick(&PIECES).bytes());
    line
}

fn any_input(random: &mut Random) -> Vec<u8> {
    let mut input = Vec::new();
    for _ in 0..1 + random.below(8) {
        let mut part = valid_request(random);
        if random.below(3) == 0 {
            for _ in 0..1 + random.below(3) {
                change(random, &mut part);
            }
        }
        input.extend(part);
    }
    if random.below(200) == 0 {
        input.extend(long_line(random));
    }
    input.truncate(INPUT_LIMIT);
    input
}

fn many_values(run: &Run, random: &mut Random) -> Vec<u8> {
    let count = 1 + random.below(MOST_VALUES);
    run.values.fetch_add(count, Ordering::Relaxed);
    (0..count).flat_map(|_| restore_and_use(random)).collect()
}

fn send(run: &Run, random: &mut Random, input: &[u8]) -> Result<()> {
    let mut stream = shared().connect()?;
    let mut rest = input;
    if random.below(4) == 0 {
        for _ in 0..1 + random.below(4) {
            let (piece, after) = rest.split_at(random.below(rest.len() + 1));
            stream.write_all(piece)?;
            run.sent.fetch_add(piece.len(), Ordering::Relaxed);
            rest = after;
            sleep(PAUSE);
        }
    }
    if random.below(8) == 0 {
        return Ok(());
    }
    stream.write_all(rest)?;
    run.sent.fetch_add(rest.len(), Ordering::Relaxed);
    run.check_memory();
    stream.shutdown(Shutdown::Write)?;
    let mut buffer = [0; 65536];
    while stream.read(&mut buffer)? > 0 {}
    Ok(())
}

fn work(run: &Run, worker: usize, end: Instant) {
    let mut random = Random::new(run.seed, worker);
    while Instant::now() < end {
        let input = match random.below(2) {
            0 => any_input(&mut random),
            _ => many_values(run, &mut random),
        };
        let mut sending = Random(1 + random.below(usize::MAX) as u64);
        run.inputs.lock().unwrap()[worker] = input.clone();
        if let Err(error) = send(run, &mut sending, &input) {
            match error.kind() {
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::NotConnected => {}
                ErrorKind::WouldBlock | ErrorKind::TimedOut => run.fail(&format!(
                    "worker {worker}: the server did not finish its connection in time"
                )),
                _ => run.fail(&format!("worker {worker}: {error}")),
            }
        }
        run.check_log();
        run.count.fetch_add(1, Ordering::Relaxed);
    }
}

fn number(name: &str) -> Option<u64> {
    env::var(name).ok().map(|value| value.parse().unwrap())
}

fn main() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let seed = number("FUZZ_SEED").unwrap_or(now.as_nanos() as u64);
    let seconds = number("FUZZ_SECONDS").unwrap_or(60);
    println!("FUZZ_SEED={seed}");
    shared();
    let run = Run {
        seed,
        values: AtomicUsize::new(0),
        inputs: Mutex::new(vec![Vec::new(); WORKERS]),
        count: AtomicUsize::new(0),
        sent: AtomicUsize::new(0),
        memory_at_start: server_reserved_memory(),
        most_memory: AtomicUsize::new(0),
    };
    let end = Instant::now() + Duration::from_secs(seconds);
    scope(|scope| {
        for worker in 0..WORKERS {
            let run = &run;
            scope.spawn(move || work(run, worker, end));
        }
        while Instant::now() < end {
            if let Err(error) = shared().check() {
                run.fail(&format!("no answer to PING: {error}"));
            }
            run.check_memory();
            sleep(CHECK_PAUSE);
        }
    });
    run.check_log();
    println!(
        "{} inputs with {} values and {} bytes in {seconds} seconds, \
         memory grew by at most {} of {MEMORY_LIMIT} bytes",
        run.count.into_inner(),
        run.values.into_inner(),
        run.sent.into_inner(),
        run.most_memory.into_inner()
    );
}
