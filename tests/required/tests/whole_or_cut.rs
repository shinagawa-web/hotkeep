use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, connect, request};

const PAUSE: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_secs(5);
const WORKERS: usize = 32;
const KEY_MARK: u8 = b'@';
const OTHER_KEY_MARK: u8 = b'#';
const ID: &str = "$2\\r\\nid\\r\\n:";
const NEXT: &[u8] = b"\r\nPING next\r\n";
const BYTES: &[u8] = b"0123456789-+ \r\n*$x\0'\"";
const NUMBERS: [&str; 14] = [
    "",
    "0",
    "-0",
    "-1",
    "-2",
    "+1",
    "01",
    "004",
    "100000",
    "2147483647",
    "2147483648",
    "536870913",
    "9223372036854775808",
    "-9223372036854775809",
];
const LINE_ENDS: [&str; 6] = ["\n", "\r", "\n\r", "\r\r\n", "\rx", " \r\n"];

struct Random(u64);

struct Case {
    input: Vec<u8>,
    rest: Vec<u8>,
    cuts: Vec<usize>,
}

struct Side {
    connection: Connection,
    key_mark: u8,
    received: Vec<u8>,
    closed: bool,
}

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }

    fn cuts(&mut self, count: usize, length: usize) -> Vec<usize> {
        let mut cuts: Vec<_> = (0..count).map(|_| 1 + self.below(length - 1)).collect();
        cuts.sort();
        cuts.dedup();
        cuts
    }
}

impl Side {
    fn new(name: &str, key_mark: u8) -> Side {
        Side {
            connection: connect(name),
            key_mark,
            received: Vec::new(),
            closed: false,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let bytes = replace(bytes, KEY_MARK, self.key_mark);
        self.connection.send_if_taken(&bytes);
    }

    fn receive(&mut self) {
        if !self.closed {
            let (received, closed) = self.connection.receive_for(PAUSE);
            self.received
                .extend(replace(&received, self.key_mark, KEY_MARK));
            self.closed = closed;
        }
    }

    fn state(&self) -> String {
        let received = self.received.escape_ascii().to_string();
        let parts = received.split(ID);
        let parts: Vec<_> = parts
            .map(|part| part.trim_start_matches(|byte: char| byte.is_ascii_digit()))
            .collect();
        let end = if self.closed { "closed" } else { "open" };
        format!("\"{}\" ({end})", parts.join(ID))
    }
}

fn replace(bytes: &[u8], old: u8, new: u8) -> Vec<u8> {
    let bytes = bytes.iter();
    bytes
        .map(|&byte| if byte == old { new } else { byte })
        .collect()
}

fn valid_request(random: &mut Random, number: usize, first: bool) -> Vec<u8> {
    let key = format!("@{number:04}-{number:04}");
    let large = "x".repeat(random.below(10000));
    let value = random.pick(&["", "value", "a\r\nb", "\"a b\"", "17", &large]);
    let version = random.pick(&["2", "3", "4", "x", "03"]);
    let arguments: &[&str] = match random.below(if first { 20 } else { 19 }) {
        0 => &["PING"],
        1 => &["ping", value],
        2..=4 => &["GET", &key],
        5..=8 => &["SET", &key, value],
        9 => &["DEL", &key],
        10 => &["del", &key, "never-set", &key],
        11 => &["HELLO"],
        12 => &["HELLO", version],
        13 => &["GET"],
        14 => &["SET", &key],
        15 => &["DEL"],
        16 => &["PING", "a", "b"],
        17 => &["UNKNOWN", &key, value],
        18 => &["GET", &key, value],
        _ => random.pick(&[&["POST", "/"], &["Host:", "a"]]),
    };
    if random.below(3) == 0 {
        return format!("{}\r\n", arguments.join(" ")).into_bytes();
    }
    let arguments: Vec<_> = arguments.iter().map(|part| part.as_bytes()).collect();
    request(&arguments)
}

fn valid_input(random: &mut Random, number: usize) -> Vec<u8> {
    let count = 1 + random.below(4);
    (0..count)
        .flat_map(|position| valid_request(random, number, position == 0))
        .collect()
}

fn number_lines(input: &[u8]) -> Vec<(usize, usize)> {
    let mut start = 0;
    let mut lines = Vec::new();
    for line in input.split_inclusive(|byte| *byte == b'\n') {
        if matches!(line[0], b'*' | b'$') {
            lines.push((start, start + line.len()));
        }
        start += line.len();
    }
    lines
}

fn break_input(random: &mut Random, input: &mut Vec<u8>) -> usize {
    let lines = number_lines(input);
    let (start, end) = if lines.is_empty() || random.below(5) == 0 {
        (0, input.len())
    } else {
        random.pick(&lines)
    };
    let position = start + random.below(end - start);
    let byte = random.pick(BYTES);
    match random.below(6) {
        0 => input[position] = byte,
        1 => input.insert(position, byte),
        2 => drop(input.remove(position)),
        3 | 4 if end - start < input.len() => {
            let number = random.pick(&NUMBERS).bytes();
            input.splice(start + 1..end - 2, number);
        }
        _ => {
            let line_end = random.pick(&LINE_ENDS).bytes();
            input.splice(end - 2..end, line_end);
        }
    }
    position.max(start + 1).min(input.len() - 1)
}

fn any_input(random: &mut Random, number: usize) -> (Vec<u8>, usize) {
    let mut input = valid_input(random, number);
    let mut cut = 1 + random.below(input.len() - 1);
    if random.below(4) > 0 {
        cut = break_input(random, &mut input);
    }
    (input, cut)
}

fn compare(whole: &mut Side, cut: &mut Side, case: &Case) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        whole.receive();
        cut.receive();
        let (whole, cut) = (whole.state(), cut.state());
        if whole == cut {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "input \"{}\", then \"{}\", cut at {:?}\nwhole: {whole}\ncut: {cut}",
            case.input.escape_ascii(),
            case.rest.escape_ascii(),
            case.cuts
        );
    }
}

fn check(case: &Case) {
    let mut whole = Side::new("whole: ", KEY_MARK);
    let mut cut = Side::new("cut: ", OTHER_KEY_MARK);
    whole.send(&case.input);
    let mut start = 0;
    for &end in case.cuts.iter().chain([&case.input.len()]) {
        cut.send(&case.input[start..end]);
        sleep(PAUSE);
        start = end;
    }
    compare(&mut whole, &mut cut, case);
    for bytes in [&case.rest, NEXT] {
        whole.send(bytes);
        cut.send(bytes);
    }
    compare(&mut whole, &mut cut, case);
}

fn check_all(cases: &[Case]) {
    let next = AtomicUsize::new(0);
    scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(case);
                }
            });
        }
    });
}

#[test]
fn cut_at_one_place() {
    let mut random = Random(1);
    let cases: Vec<_> = (0..700)
        .map(|number| {
            let (input, cut) = any_input(&mut random, number);
            let cuts = if random.below(4) > 0 {
                vec![cut]
            } else {
                random.cuts(1, input.len())
            };
            let rest = Vec::new();
            Case { input, rest, cuts }
        })
        .collect();
    check_all(&cases);
}

#[test]
fn cut_at_several_places() {
    let mut random = Random(2);
    let cases: Vec<_> = (1000..1300)
        .map(|number| {
            let (input, _) = any_input(&mut random, number);
            let count = 2 + random.below(5);
            let cuts = random.cuts(count, input.len());
            let rest = Vec::new();
            Case { input, rest, cuts }
        })
        .collect();
    check_all(&cases);
}

#[test]
fn cut_at_every_place() {
    let mut random = Random(3);
    let inputs = (2000..).map(|number| any_input(&mut random, number).0);
    let cases: Vec<_> = inputs
        .filter(|input| input.len() < 50)
        .take(12)
        .flat_map(|input| {
            (1..input.len()).map(move |cut| Case {
                input: input.clone(),
                rest: Vec::new(),
                cuts: vec![cut],
            })
        })
        .collect();
    check_all(&cases);
}

#[test]
fn rest_arrives_later() {
    let mut random = Random(4);
    let cases: Vec<_> = (3000..3200)
        .map(|number| {
            let (mut input, _) = any_input(&mut random, number);
            let length = 2 + random.below(input.len() - 2);
            let rest = input.split_off(length);
            let cuts = random.cuts(2, length);
            Case { input, rest, cuts }
        })
        .collect();
    check_all(&cases);
}
