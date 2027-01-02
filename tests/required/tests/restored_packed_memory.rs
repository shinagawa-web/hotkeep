use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{
    Connection, OK, bulk, exchange, expect_list, expect_set, hgetall, on_connection, request, run,
    start_server,
};

const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const HASH: u8 = 16;
const SORTED_SET: u8 = 17;
const LIST: u8 = 18;
const SET: u8 = 20;
const POLYNOMIAL: u64 = 0xad93d23594c935a9;
const MEGABYTE: usize = 1024 * 1024;
const NUMBERS: usize = 2_000_000;
const IN_ONE_NODE: usize = 50_000;
const MOST_ADDED: usize = 60 * MEGABYTE;
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const ID: &str = "0123456789012345678901234567890123456789";

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn restore(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    let content = [value, b"\x51\x00"].concat();
    let dumped = [&content[..], &checksum(&content).to_le_bytes()].concat();
    let words = [b"RESTORE", key.as_bytes(), b"0", &dumped];
    connection.send(&request(&words));
    connection.expect_reply_within(reply, PATIENCE);
}

fn expect_bad(connection: &mut Connection, value: &[u8]) {
    restore(connection, "packed:bad", value, BAD_DATA);
    run(connection, "EXISTS packed:bad", b":0\r\n");
}

fn length(length: usize) -> Vec<u8> {
    [&[0x80][..], &(length as u32).to_be_bytes()].concat()
}

fn text(bytes: &[u8]) -> Vec<u8> {
    [&length(bytes.len()), bytes].concat()
}

fn entry(text: &str) -> Vec<u8> {
    let start = [0x80 | text.len() as u8];
    let size = [text.len() as u8 + 1];
    [&start, text.as_bytes(), &size].concat()
}

fn listpack(texts: &[String]) -> Vec<u8> {
    let entries: Vec<_> = texts.iter().flat_map(|text| entry(text)).collect();
    let start = (entries.len() as u32 + 7).to_le_bytes();
    let count = (texts.len() as u16).to_le_bytes();
    [&start[..], &count, &entries, b"\xff"].concat()
}

fn small(kind: u8, texts: &[String]) -> Vec<u8> {
    [&[kind][..], &text(&listpack(texts))].concat()
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|number| format!("n{number}")).collect()
}

fn packed_ones(count: usize) -> Vec<u8> {
    let total = 2 * count + 7;
    let mut packed = vec![7];
    packed.extend((total as u32).to_le_bytes());
    packed.extend(b"\xff\xff\x01\x01");
    let left = 2 * count - 2;
    packed.extend(b"\xe0\xff\x01".repeat(left / 264));
    packed.extend(b"\x01\x01\x01".repeat(left % 264 / 2));
    packed.extend(b"\x00\xff");
    [&[0xc3][..], &length(packed.len()), &length(total), &packed].concat()
}

fn list_of_ones(count: usize) -> Vec<u8> {
    let node = [&[2][..], &packed_ones(IN_ONE_NODE)].concat();
    let nodes = count / IN_ONE_NODE;
    [&length(nodes), &node.repeat(nodes)[..]].concat()
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly_within(1, PATIENCE));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn most_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"server"]));
    let size: usize = receive_line(connection)[1..].parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(size + 2)).unwrap();
    let mut lines = text.lines();
    let id = lines.find_map(|line| line.strip_prefix("process_id:"));
    let status = fs::read_to_string(format!("/proc/{}/status", id.unwrap())).unwrap();
    let mut words = status.split_whitespace();
    words.find(|word| *word == "VmHWM:").unwrap();
    words.next().unwrap().parse::<usize>().unwrap() * 1024
}

fn expect_little_more(connection: &mut Connection, before: usize) {
    let added = most_memory(connection) - before;
    assert!(added < MOST_ADDED, "the server used {added} bytes more");
}

fn answer_replica(stream: TcpStream, file: &[u8]) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    while stream.read_line(&mut line).is_ok_and(|size| size > 0) {
        let reply = match line.trim_end() {
            "HOTKEEP.FOLLOW" => {
                "-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n"
            }
            "PING" => "+PONG\r\n",
            "REPLCONF" => "+OK\r\n",
            "PSYNC" => break,
            _ => "",
        };
        stream.get_mut().write_all(reply.as_bytes()).unwrap();
        line.clear();
    }
    let start = format!("+FULLRESYNC {ID} 100\r\n${}\r\n", file.len());
    let _ = stream
        .get_mut()
        .write_all(&[start.as_bytes(), file].concat());
    let _ = io::copy(&mut stream, &mut io::sink());
}

fn serve_copies(file: Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    spawn(move || {
        for stream in listener.incoming() {
            answer_replica(stream.unwrap(), &file);
        }
    });
    port
}

fn wait_for_length(connection: &mut Connection, key: &str, expected: usize) {
    let deadline = Instant::now() + PATIENCE;
    let expected = format!(":{expected}");
    loop {
        connection.send(&request(&[b"LLEN", key.as_bytes()]));
        let reply = receive_line(connection);
        if reply == expected {
            return;
        }
        assert!(Instant::now() < deadline, "the copy is late: {reply}");
        sleep(PAUSE);
    }
}

#[test]
fn many_numbers_in_few_bytes_are_restored_with_little_memory() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = most_memory(connection);
    let value = [&[LIST][..], &list_of_ones(NUMBERS)].concat();
    restore(connection, "numbers", &value, OK);
    expect_little_more(connection, before);
    run(
        connection,
        "LLEN numbers",
        format!(":{NUMBERS}\r\n").as_bytes(),
    );
    run(connection, "LINDEX numbers -1", &bulk(b"1"));
}

#[test]
fn many_numbers_in_few_bytes_are_copied_with_little_memory() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = most_memory(connection);
    let list = list_of_ones(NUMBERS);
    let start = [b"VALKEY080\xfe\x00", &[LIST][..], &text(b"numbers")].concat();
    let port = serve_copies([&start, &list, &b"\xff\0\0\0\0\0\0\0\0"[..]].concat());
    run(connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    wait_for_length(connection, "numbers", NUMBERS);
    expect_little_more(connection, before);
}

#[test]
fn text_that_claims_more_than_its_bytes_can_give_is_refused() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = most_memory(connection);
    let packed = b"\x00a\xe0\xff\x00\xe0\xff\x00";
    for claimed in [528, 530, 705, 500 * MEGABYTE] {
        let size = length(packed.len());
        let value = [&[0, 0xc3][..], &size, &length(claimed), packed].concat();
        expect_bad(connection, &value);
    }
    let value = [&[0, 0xc3][..], &length(packed.len()), &length(529), packed];
    restore(connection, "claimed", &value.concat(), OK);
    run(connection, "GET claimed", &bulk(&[b'a'; 529]));
    expect_little_more(connection, before);
}

#[test]
fn lists_of_many_small_and_long_values_keep_their_order() {
    on_connection(|connection| {
        let mut values = names(3000);
        values.splice(1000..1000, (0..2000).map(|number| number.to_string()));
        let long = "x".repeat(10_000);
        let nodes = [
            [&[2][..], &text(&listpack(&values))].concat(),
            [&[1][..], &text(long.as_bytes())].concat(),
            [&[2][..], &text(&listpack(&values[..1500]))].concat(),
        ];
        restore(
            connection,
            "packed:list",
            &[&[LIST, 3][..], &nodes.concat()].concat(),
            OK,
        );
        let after = values[..1500].to_vec();
        values.push(long);
        values.extend(after);
        expect_list(connection, b"packed:list", &values);
    });
}

#[test]
fn many_small_entries_are_restored_or_refused_as_a_whole() {
    on_connection(|connection| {
        let names = names(6000);
        restore(connection, "packed:set", &small(SET, &names), OK);
        expect_set(connection, b"packed:set", &names);
        restore(connection, "packed:hash", &small(HASH, &names), OK);
        let pairs = names.as_chunks::<2>().0.iter();
        let pairs: Vec<_> = pairs.map(|[name, value]| (name, value)).collect();
        hgetall(connection, b"packed:hash", &pairs);
        let scored = names.iter().enumerate();
        let scored = scored.flat_map(|(score, name)| [name.clone(), score.to_string()]);
        let scored: Vec<_> = scored.collect();
        restore(connection, "packed:sorted", &small(SORTED_SET, &scored), OK);
        run(connection, "ZRANK packed:sorted n5999", b":5999\r\n");
        let twice = [&names[..], &names[..2]].concat();
        expect_bad(connection, &small(SET, &twice));
        expect_bad(connection, &small(HASH, &twice));
        let twice = [&scored[..], &scored[..2]].concat();
        expect_bad(connection, &small(SORTED_SET, &twice));
        let mut cut = small(SET, &names);
        cut[5] ^= 1;
        expect_bad(connection, &cut);
    });
}

#[test]
fn replicas_get_lists_with_long_and_short_values() {
    let (primary, replica) = (start_server(), start_server());
    let (from, to) = (&mut primary.connect(""), &mut replica.connect(""));
    let values = ["a".into(), "x".repeat(10_000), "b".into(), "y".repeat(300)];
    let words = [&["RPUSH".into(), "long".into()][..], &values].concat();
    let words: Vec<_> = words.iter().map(String::as_bytes).collect();
    exchange(from, &request(&words), b":4\r\n");
    run(to, &format!("REPLICAOF 127.0.0.1 {}", primary.port()), OK);
    wait_for_length(to, "long", values.len());
    expect_list(to, b"long", &values);
}
