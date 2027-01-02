use support::{Connection, OK, array, count_present, request, run, set_many, start_server_with};

const NAME: &str = "maxmemory-samples";
const LIMITS: &str = "argument must be between 1 and 64 inclusive";
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const RARE: usize = 50;
const OFTEN: usize = 950;
const REMOVED: usize = 50;
const SIZE: usize = 10_000;
const STEP: usize = 50_000;

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive_text(connection: &mut Connection) -> Vec<u8> {
    let length = receive_line(connection)[1..].parse::<usize>().unwrap();
    let mut text = connection.receive_exactly(length + 2);
    text.truncate(length);
    text
}

fn expect_setting(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn choose(connection: &mut Connection, name: &str, value: &str) {
    run(connection, &format!("CONFIG SET {name} {value}"), OK);
}

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let text = String::from_utf8(receive_text(connection)).unwrap();
    let mut lines = text.lines();
    let used = lines.find_map(|line| line.strip_prefix("used_memory:"));
    used.unwrap().parse().unwrap()
}

fn count_keys(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"DBSIZE"]));
    receive_line(connection)[1..].parse().unwrap()
}

/// Of 50 keys that are rarely used, how many are left after about as many keys were removed.
fn rare_keys_left(samples: &str) -> usize {
    let arguments = ["--maxmemory-policy", "allkeys-lfu", "--maxmemory-samples"];
    let arguments = [&arguments[..], &[samples]].concat();
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    expect_setting(&mut connection, samples);
    set_many(&mut connection, "source", 0..1, SIZE);
    connection.send(&request(&[b"DUMP", &support::key("source", 0)]));
    let dumped = receive_text(&mut connection);
    run(&mut connection, "FLUSHALL", OK);
    for (name, count, uses) in [("rare", RARE, "1"), ("often", OFTEN, "200")] {
        for number in 0..count {
            let key = support::key(name, number);
            let uses = uses.as_bytes();
            connection.send(&request(&[b"RESTORE", &key, b"0", &dumped, b"FREQ", uses]));
            connection.expect_reply(OK);
        }
    }
    let mut limit = used_memory(&mut connection);
    while count_keys(&mut connection) > RARE + OFTEN - REMOVED {
        limit -= STEP;
        choose(&mut connection, "maxmemory", &limit.to_string());
        run(&mut connection, "PING", b"+PONG\r\n");
    }
    count_present(&mut connection, "rare", 0..RARE)
}

#[test]
fn read_and_changed() {
    let server = start_server_with(&["--maxmemory-samples", "7"], &[]);
    let mut connection = server.connect("");
    expect_setting(&mut connection, "7");
    for value in ["1", "64", "5"] {
        choose(&mut connection, NAME, value);
        expect_setting(&mut connection, value);
    }
    for (value, reason) in [
        ("0", LIMITS),
        ("65", LIMITS),
        ("-1", LIMITS),
        ("many", NO_NUMBER),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        let line = format!("CONFIG SET maxmemory 100mb {NAME} {value}");
        run(&mut connection, &line, error.as_bytes());
        expect_setting(&mut connection, "5");
        let shown = array(&["maxmemory", "0"]);
        run(&mut connection, "CONFIG GET maxmemory", &shown);
    }
}

#[test]
fn starts_at_5_and_is_described() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    expect_setting(&mut connection, "5");
    run(
        &mut connection,
        "CONFIG INFO maxmemory-samples",
        b"*1\r\n*8\r\n$4\r\nname\r\n$17\r\nmaxmemory-samples\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*0\r\n$5\r\nrange\r\n*2\r\n$1\r\n1\r\n$2\r\n64\r\n",
    );
}

#[test]
fn more_samples_find_more_of_the_keys_to_remove() {
    let (few, many) = (rare_keys_left("1"), rare_keys_left("64"));
    println!("{few} are left with 1 sample, {many} with 64");
    assert!(
        few > RARE / 2 && many < RARE / 2,
        "of {RARE} rarely used keys {few} are left with 1 sample, {many} with 64"
    );
}
