use support::{Connection, on_connection, request, run, set};

const OK: &[u8] = b"+OK\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NOT_VALID: &[u8] = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";
const DAMAGED: &[u8] = b"-INVALIDOBJ Corrupted HLL object detected\r\n";
const EMPTY: &[u8] = b"HLL:";
const RARE: [usize; 11] = [
    8695, 10580, 34094, 35003, 41505, 63556, 68472, 74088, 107384, 114715, 115332,
];

fn ask(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\n") {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn count(connection: &mut Connection, keys: &str) -> i64 {
    let words: Vec<_> = keys.split(' ').map(str::as_bytes).collect();
    let reply = ask(connection, &[&[b"PFCOUNT".as_slice()], &words[..]].concat());
    let text = String::from_utf8(reply).unwrap();
    text.trim().trim_start_matches(':').parse().unwrap()
}

fn expect_near(connection: &mut Connection, keys: &str, wanted: i64) {
    for _ in 0..2 {
        let found = count(connection, keys);
        assert!((found - wanted).abs() * 20 <= wanted, "{keys}: {found}");
    }
}

fn add(connection: &mut Connection, key: &str, elements: impl Iterator<Item = usize>) {
    let elements: Vec<_> = elements.map(|number| format!("member-{number}")).collect();
    let mut words = vec![b"PFADD".as_slice(), key.as_bytes()];
    words.extend(elements.iter().map(String::as_bytes));
    assert_eq!(ask(connection, &words), ONE);
}

// Valkey does not know these values, so there is nothing to test on it.
fn on_older_values(exchanges: impl FnOnce(&mut Connection)) {
    on_connection(|connection| {
        let server = b"INFO server"
            .split(|byte| *byte == b' ')
            .collect::<Vec<_>>();
        connection.send(&request(&server));
        let length = String::from_utf8(connection.receive_exactly(1)).unwrap();
        assert_eq!(length, "$");
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            line.extend(connection.receive_exactly(1));
        }
        let length: usize = String::from_utf8(line).unwrap().trim().parse().unwrap();
        let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
        if !text.contains("server_name:valkey") {
            exchanges(connection);
        }
    });
}

fn start(connection: &mut Connection, keys: &[&str]) {
    for key in keys {
        set(connection, key.as_bytes(), EMPTY);
    }
}

#[test]
fn a_small_value_takes_elements_and_is_counted() {
    on_older_values(|connection| {
        start(connection, &["older-small"]);
        run(connection, "PFADD older-small", ZERO);
        run(connection, "PFCOUNT older-small", ZERO);
        run(connection, "PFADD older-small a b c", ONE);
        run(connection, "PFCOUNT older-small", b":3\r\n");
        run(connection, "PFADD older-small a", ZERO);
        run(connection, "PFADD older-small d", ONE);
        run(connection, "PFCOUNT older-small", b":4\r\n");
        run(connection, "GETRANGE older-small 0 2", b"$3\r\nHLL\r\n");
        for number in RARE {
            let key = format!("older-rare-{number}");
            start(connection, &[&key]);
            add(connection, &key, [number].into_iter());
            run(connection, &format!("PFCOUNT {key}"), ONE);
            run(connection, &format!("PFADD {key} a"), ONE);
            run(connection, &format!("PFCOUNT {key}"), b":2\r\n");
        }
    });
}

#[test]
fn a_value_grows_and_is_counted_between() {
    on_older_values(|connection| {
        start(connection, &["older-grows", "older-once"]);
        for first in (0..6000).step_by(200) {
            add(connection, "older-grows", first..first + 200);
            expect_near(connection, "older-grows", first as i64 + 200);
        }
        add(connection, "older-once", 0..120_000);
        expect_near(connection, "older-once", 120_000);
        add(connection, "older-once", 120_000..140_000);
        expect_near(connection, "older-once", 140_000);
    });
}

#[test]
fn values_are_merged_with_each_other() {
    on_older_values(|connection| {
        let keys = ["older-a", "older-b", "older-c", "older-few", "older-less"];
        start(connection, &keys);
        for (key, numbers) in keys
            .iter()
            .zip([0..5000, 4000..9000, 0..700, 0..300, 200..500])
        {
            add(connection, key, numbers);
        }
        for (sources, wanted) in [
            ("older-a older-b", 9000),
            ("older-few older-less", 500),
            ("older-c older-less older-few", 700),
            ("older-few older-a", 5000),
        ] {
            expect_near(connection, sources, wanted);
            let target = format!("older-to-{wanted}");
            run(connection, &format!("PFMERGE {target} {sources}"), OK);
            expect_near(connection, &target, wanted);
            run(connection, &format!("PFMERGE {target} {sources}"), OK);
            expect_near(connection, &target, wanted);
            run(connection, &format!("PFMERGE {target} older-b"), OK);
            run(connection, &format!("PFMERGE {target} older-few"), OK);
            run(connection, &format!("PFMERGE {target} older-a"), OK);
            let all = format!("{sources} older-a older-b older-few");
            assert_eq!(count(connection, &target), count(connection, &all));
        }
    });
}

#[test]
fn values_do_not_merge_with_new_ones() {
    on_older_values(|connection| {
        start(connection, &["older-empty", "older-one"]);
        run(connection, "PFADD older-one a", ONE);
        run(connection, "PFADD older-new a", ONE);
        run(connection, "PFCOUNT older-one older-new", NOT_VALID);
        run(connection, "PFMERGE older-one older-new", NOT_VALID);
        run(connection, "PFMERGE older-new older-one", NOT_VALID);
        run(connection, "PFCOUNT older-empty older-new", ONE);
        run(connection, "PFMERGE older-empty older-new", OK);
        run(connection, "GETRANGE older-empty 0 3", b"$4\r\nHYLL\r\n");
    });
}

#[test]
fn a_damaged_value_gives_an_error() {
    on_older_values(|connection| {
        for (value, error) in [
            (b"HLL:\xff\0\0".as_slice(), NOT_VALID),
            (b"HLL:\0\0\x02\0\0\x01", DAMAGED),
            (b"HLL:\0\0", DAMAGED),
        ] {
            set(connection, b"older-damaged", value);
            run(connection, "PFCOUNT older-damaged", error);
            run(connection, "PFADD older-damaged a", error);
            run(connection, "PFCOUNT older-damaged older-none", error);
        }
    });
}
