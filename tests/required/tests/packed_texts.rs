use std::fs;
use support::{
    Connection, OK, OwnServer, array, free_port, get, request, run, start_server, start_server_with,
};

const NAME: &str = "rdbcompression";
const CHOICES: [&str; 5] = ["no", "yes", "lzf", "lz4", "zstd"];
const PACKED: u8 = 0xc3;
const LEAST_SAVED: usize = 5;
const SUM: usize = 8;
const END: usize = SUM + 2;

fn set_choice(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

fn expect_choice(connection: &mut Connection, value: &str) {
    let shown = array(&[NAME, value]);
    run(connection, &format!("CONFIG GET {NAME}"), &shown);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    let line = read_line(connection);
    let length: usize = line.strip_prefix('$').unwrap().parse().unwrap();
    let mut bytes = connection.receive_exactly(length + 2);
    bytes.truncate(length);
    bytes
}

fn dump(connection: &mut Connection, key: &str) -> Vec<u8> {
    ask(connection, &[b"DUMP", key.as_bytes()])
}

fn dump_text(connection: &mut Connection, text: &[u8]) -> Vec<u8> {
    connection.send(&request(&[b"SET", b"text", text]));
    connection.expect_reply(OK);
    let dumped = dump(connection, "text");
    connection.send(&request(&[b"RESTORE", b"copy", b"0", &dumped, b"REPLACE"]));
    connection.expect_reply(OK);
    get(connection, b"copy", &support::bulk(text));
    dumped[1..dumped.len() - END].to_vec()
}

fn read_length(rest: &mut &[u8]) -> usize {
    let (first, after) = rest.split_first().unwrap();
    let (length, width) = match first {
        0..0x40 => (usize::from(*first), 0),
        0x40..0x80 => (usize::from(first & 0x3f) << 8 | usize::from(after[0]), 1),
        _ => (
            u32::from_be_bytes(after[..4].try_into().unwrap()) as usize,
            4,
        ),
    };
    *rest = &after[width..];
    length
}

fn unpack(mut rest: &[u8]) -> Vec<u8> {
    let mut text = Vec::new();
    while let [first, after @ ..] = rest {
        rest = after;
        let mut count = usize::from(first >> 5);
        if count == 0 {
            let (run, after) = rest.split_at(usize::from(*first) + 1);
            text.extend(run);
            rest = after;
            continue;
        }
        if count == 7 {
            count += usize::from(rest[0]);
            rest = &rest[1..];
        }
        let distance = (usize::from(first & 0x1f) << 8 | usize::from(rest[0])) + 1;
        rest = &rest[1..];
        (0..count + 2).for_each(|_| text.push(text[text.len() - distance]));
    }
    text
}

fn expect_packed(written: &[u8], text: &[u8]) -> usize {
    assert_eq!(written[0], PACKED, "{}", text.len());
    let mut rest = &written[1..];
    let packed = read_length(&mut rest);
    assert_eq!(read_length(&mut rest), text.len());
    assert_eq!(rest.len(), packed);
    assert!(packed + LEAST_SAVED <= text.len(), "{packed}");
    assert!(unpack(rest) == text, "a text of {} bytes", text.len());
    packed
}

fn expect_plain(written: &[u8], text: &[u8]) {
    let mut rest = written;
    assert_eq!(read_length(&mut rest), text.len());
    assert!(rest == text, "a text of {} bytes", text.len());
}

fn noise(length: usize) -> Vec<u8> {
    let mut number = 0x9e37_79b9_7f4a_7c15_u64;
    let next = |_| {
        number ^= number << 13;
        number ^= number >> 7;
        number ^= number << 17;
        number as u8
    };
    (0..length).map(next).collect()
}

#[test]
fn the_setting_changes_while_the_server_runs() {
    let server = start_server();
    let mut connection = server.connect("");
    for choice in CHOICES {
        set_choice(&mut connection, &choice.to_uppercase());
        expect_choice(&mut connection, choice);
    }
    let error = "-ERR CONFIG SET failed (possibly related to argument 'rdbcompression') - \
                 argument(s) must be one of the following: no, yes, lzf, lz4, zstd\r\n";
    let line = format!("CONFIG SET maxmemory 100mb {NAME} on");
    run(&mut connection, &line, error.as_bytes());
    expect_choice(&mut connection, "zstd");
    let shown = array(&["maxmemory", "0"]);
    run(&mut connection, "CONFIG GET maxmemory", &shown);
    let start = b"*1\r\n*8\r\n$4\r\nname\r\n$14\r\nrdbcompression\r\n$4\r\ntype\r\n$4\r\nenum\r\n\
                  $5\r\nflags\r\n*0\r\n$6\r\nvalues\r\n";
    let described = [&start[..], &array(&CHOICES)].concat();
    run(&mut connection, &format!("CONFIG INFO {NAME}"), &described);
}

#[test]
fn the_setting_in_a_file() {
    let port = free_port().unwrap();
    let path = std::env::temp_dir().join(format!("hotkeep-packed-texts-{port}"));
    fs::write(&path, format!("{NAME} LZ4\n")).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect_choice(&mut connection, "lz4");
    set_choice(&mut connection, "no");
    run(&mut connection, "CONFIG REWRITE", OK);
    let written = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(written.contains(&format!("{NAME} no\n")), "{written}");
    let server = start_server_with(&["--rdbcompression", "no"], &[]);
    let mut connection = server.connect("");
    expect_plain(&dump_text(&mut connection, &[b'a'; 100]), &[b'a'; 100]);
}

#[test]
fn long_texts_are_packed_in_a_dump() {
    let server = start_server();
    let mut connection = server.connect("");
    for choice in CHOICES {
        set_choice(&mut connection, choice);
        for length in [12, 20, 21, 22, 63, 64, 100, 264, 300, 10_000, 100_000] {
            let text = vec![b'a'; length];
            let written = dump_text(&mut connection, &text);
            if length <= 20 || choice == "no" {
                expect_plain(&written, &text);
            } else {
                let packed = expect_packed(&written, &text);
                assert!(packed < 10 + length / 50, "{packed} of {length}");
            }
        }
    }
}

#[test]
fn texts_that_repeat_in_other_ways() {
    let server = start_server();
    let mut connection = server.connect("");
    set_choice(&mut connection, "yes");
    let lines: String = (0..20_000)
        .map(|number| format!("{{\"id\":{number},\"name\":\"user:{}\"}}\n", number * 7919))
        .collect();
    let packed = expect_packed(
        &dump_text(&mut connection, lines.as_bytes()),
        lines.as_bytes(),
    );
    assert!(packed < lines.len() * 2 / 3, "{packed} of {}", lines.len());
    let text = noise(70_000);
    for (start, distance) in [(0, 1000), (0, 8192), (60_000, 5000)] {
        let once = &text[start..start + distance];
        let twice = [once, once].concat();
        let written = dump_text(&mut connection, &twice);
        assert!(expect_packed(&written, &twice) < twice.len() * 3 / 5);
    }
    let digits = b"12345678901234567890123";
    expect_packed(&dump_text(&mut connection, digits), digits);
}

#[test]
fn texts_that_do_not_get_shorter() {
    let server = start_server();
    let mut connection = server.connect("");
    set_choice(&mut connection, "yes");
    let text = noise(70_000);
    for length in [21, 100, 1000, 70_000] {
        let written = dump_text(&mut connection, &text[..length]);
        expect_plain(&written, &text[..length]);
    }
    let once = &text[..8300];
    for length in [3, 4, 7, 10] {
        let again = [once, &once[8200..8200 + length]].concat();
        expect_plain(&dump_text(&mut connection, &again), &again);
    }
}

#[test]
fn every_kind_of_value() {
    let server = start_server();
    let mut connection = server.connect("");
    let long = "ab".repeat(100);
    let lines = [
        format!("RPUSH list {long} {long}x"),
        format!("SADD set {long} {long}x"),
        format!("HSET hash {long} {long}"),
        format!("HSET ends {long} {long}"),
        format!("ZADD sorted 1 {long} 2 {long}x"),
        format!("XADD stream 1-1 {long} {long}"),
        format!("XADD groups 1-1 {long} {long}"),
    ];
    for line in &lines {
        connection.send(&request(
            &line.split(' ').map(str::as_bytes).collect::<Vec<_>>(),
        ));
        let reply = read_line(&mut connection);
        assert!(!reply.starts_with('-'), "{reply}");
        if reply.starts_with('$') {
            read_line(&mut connection);
        }
    }
    let line = format!("HPEXPIREAT ends 4000000000000 FIELDS 1 {long}");
    run(&mut connection, &line, b"*1\r\n:1\r\n");
    run(
        &mut connection,
        &format!("XGROUP CREATE groups {long} 0"),
        OK,
    );
    run(
        &mut connection,
        &format!("XGROUP CREATECONSUMER groups {long} {long}"),
        b":1\r\n",
    );
    for line in &lines {
        let key = line.split(' ').nth(1).unwrap();
        set_choice(&mut connection, "no");
        let plain = dump(&mut connection, key);
        assert!(plain.len() > 2 * long.len(), "{key}: {}", plain.len());
        set_choice(&mut connection, "yes");
        let packed = dump(&mut connection, key);
        assert!(packed.len() < 200, "{key}: {}", packed.len());
        for dumped in [&packed, &plain] {
            let words = [b"RESTORE", &b"copy"[..], b"0", dumped, b"REPLACE"];
            connection.send(&request(&words));
            connection.expect_reply(OK);
            assert!(dump(&mut connection, "copy").len() < 200, "{key}");
            set_choice(&mut connection, "no");
            assert_eq!(dump(&mut connection, "copy").len(), plain.len(), "{key}");
            set_choice(&mut connection, "yes");
        }
    }
}

fn copy(server: &OwnServer) -> Vec<u8> {
    let mut connection = server.connect("replica: ");
    run(&mut connection, "REPLCONF capa eof capa psync2", OK);
    run(&mut connection, "REPLCONF version 9.2.2", OK);
    connection.send(&request(&[b"PSYNC", b"?", b"-1"]));
    assert!(read_line(&mut connection).starts_with("+FULLRESYNC"));
    let mut line = read_line(&mut connection);
    while line.is_empty() {
        line = read_line(&mut connection);
    }
    let mark = line.strip_prefix("$EOF:").unwrap().as_bytes();
    let mut file = connection.receive_exactly(mark.len());
    while !file.ends_with(mark) {
        file.extend(connection.receive_exactly(1));
    }
    file
}

#[test]
fn texts_in_a_copy() {
    let server = start_server();
    let mut connection = server.connect("");
    let (key, value) = ("key".repeat(50), "value".repeat(100));
    run(&mut connection, &format!("SET {key} {value}"), OK);
    let library = format!(
        "#!lua name=one\nserver.register_function('one', function() return 1 end) --{}",
        "z".repeat(300)
    );
    connection.send(&request(&[b"FUNCTION", b"LOAD", library.as_bytes()]));
    connection.expect_reply(b"$3\r\none\r\n");
    for choice in CHOICES {
        set_choice(&mut connection, choice);
        let file = copy(&server);
        for text in [&key, &value, &library] {
            let text = text.as_bytes();
            let is_plain = file.windows(text.len()).any(|part| part == text);
            assert_eq!(is_plain, choice == "no", "{choice}");
        }
        assert_eq!(file.len() < 500, choice != "no", "{}", file.len());
    }
}
