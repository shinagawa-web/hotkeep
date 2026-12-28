use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, bulk, exchange, key, on_connection, request, run, set_many,
};

const KEYS: usize = 10;
const MOST_TRIES: usize = 20_000;
const MANY: usize = 5000;

fn random_key(connection: &mut Connection) -> Vec<u8> {
    connection.send(&request(&[b"RANDOMKEY"]));
    let mut length = connection.receive_exactly(4);
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let digits = str::from_utf8(&length[1..length.len() - 2]).unwrap();
    let length: usize = digits.parse().unwrap();
    let mut name = connection.receive_exactly(length + 2);
    name.truncate(length);
    name
}

fn expect_only(connection: &mut Connection, name: &[u8]) {
    for _ in 0..20 {
        run(connection, "RANDOMKEY", &bulk(name));
    }
}

#[test]
fn each_key_comes_at_some_time() {
    on_connection(|connection| {
        run(connection, "RANDOMKEY", MISSING);
        run(connection, "SET key:0 value", OK);
        expect_only(connection, b"key:0");

        set_many(connection, "key", 0..KEYS, 10);
        let expected: BTreeSet<_> = (0..KEYS).map(|number| key("key", number)).collect();
        let mut found = BTreeSet::new();
        for _ in 0..MOST_TRIES {
            found.insert(random_key(connection));
            if found.len() == KEYS {
                break;
            }
        }
        assert_eq!(found, expected);

        set_many(connection, "many", 0..MANY, 10);
        let names: Vec<_> = (0..MANY).map(|number| key("many", number)).collect();
        let mut words = vec![b"DEL".as_slice()];
        words.extend(names.iter().map(Vec::as_slice));
        let reply = format!(":{MANY}\r\n");
        exchange(connection, &request(&words), reply.as_bytes());
        assert!(expected.contains(&random_key(connection)));

        for number in 1..KEYS {
            run(connection, &format!("PEXPIRE key:{number} 1"), b":1\r\n");
        }
        sleep(Duration::from_millis(20));
        expect_only(connection, b"key:0");
        run(connection, "RENAME key:0 other", OK);
        expect_only(connection, b"other");
        run(connection, "DEL other", b":1\r\n");
        run(connection, "randomkey", MISSING);
    });
}
