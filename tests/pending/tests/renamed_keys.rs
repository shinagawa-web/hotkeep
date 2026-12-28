use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_list, expect_seconds_left,
    expect_set, get, hgetall, on_connection, request, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";
const SAME: &[u8] = b"-ERR source and destination objects are the same\r\n";
const TYPES: [&str; 5] = ["string", "hash", "list", "set", "zset"];
const SIZES: [usize; 2] = [3, 2000];
const PATIENCE: Duration = Duration::from_secs(5);
const CLIENTS: usize = 4;
const ROUNDS: usize = 300;
const NAMES: usize = 5;

fn items(name: &str, size: usize) -> Vec<String> {
    (0..size).map(|n| format!("{name}-{n:05}")).collect()
}

fn fill(connection: &mut Connection, kind: &str, key: &str, name: &str, size: usize) {
    let items = items(name, size);
    let numbers: Vec<_> = (0..size).map(|n| n.to_string()).collect();
    let command = match kind {
        "string" => return set(connection, key.as_bytes(), items.concat().as_bytes()),
        "hash" => "HSET",
        "list" => "RPUSH",
        "set" => "SADD",
        _ => "ZADD",
    };
    let mut words = vec![command.as_bytes(), key.as_bytes()];
    for (item, number) in items.iter().zip(&numbers) {
        match kind {
            "hash" => words.extend([item.as_bytes(), number.as_bytes()]),
            "zset" => words.extend([number.as_bytes(), item.as_bytes()]),
            _ => words.push(item.as_bytes()),
        }
    }
    let reply = format!(":{size}\r\n");
    exchange(connection, &request(&words), reply.as_bytes());
}

fn expect(connection: &mut Connection, kind: &str, key: &str, name: &str, size: usize) {
    let items = items(name, size);
    run(
        connection,
        &format!("TYPE {key}"),
        format!("+{kind}\r\n").as_bytes(),
    );
    let numbered = items.iter().enumerate();
    match kind {
        "string" => get(connection, key.as_bytes(), &bulk(items.concat().as_bytes())),
        "hash" => {
            let fields: Vec<_> = numbered.map(|(n, item)| (item, n.to_string())).collect();
            hgetall(connection, key.as_bytes(), &fields);
        }
        "list" => expect_list(connection, key.as_bytes(), &items),
        "set" => expect_set(connection, key.as_bytes(), &items),
        _ => {
            let members: Vec<_> = numbered
                .flat_map(|(n, item)| [item.clone(), n.to_string()])
                .collect();
            run(
                connection,
                &format!("ZRANGE {key} 0 -1 WITHSCORES"),
                &array(&members),
            );
        }
    }
}

fn change(connection: &mut Connection, kind: &str, key: &str) {
    let (line, reply): (_, &[u8]) = match kind {
        "string" => ("SET KEY changed", OK),
        "hash" => ("HSET KEY new-00000 changed", ZERO),
        "list" => ("LPOP KEY", b"$9\r\nnew-00000\r\n"),
        "set" => ("SREM KEY new-00000", ONE),
        _ => ("ZADD KEY 7000 new-00000", ZERO),
    };
    run(connection, &line.replace("KEY", key), reply);
}

fn expire(connection: &mut Connection, key: &str, seconds: usize) {
    run(connection, &format!("EXPIRE {key} {seconds}"), ONE);
}

fn no_expiry(connection: &mut Connection, key: &str) {
    run(connection, &format!("TTL {key}"), NO_EXPIRY);
}

fn missing(connection: &mut Connection, key: &str) {
    run(connection, &format!("EXISTS {key}"), ZERO);
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if connection.receive_exactly(ZERO.len()) == ZERO {
            return;
        }
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn check_moved(name: &str, command: &str, reply: &[u8]) {
    on_connection(|connection| {
        for kind in TYPES {
            for size in SIZES {
                for expiry in [false, true] {
                    let old = format!("{name}-{kind}-{size}-{expiry}-old");
                    let new = format!("{name}-{kind}-{size}-{expiry}-new");
                    fill(connection, kind, &old, "new", size);
                    if expiry {
                        expire(connection, &old, 5000);
                    }
                    run(connection, &format!("{command} {old} {new}"), reply);
                    let mut present = vec![new];
                    if command == "COPY" {
                        present.push(old);
                    } else {
                        missing(connection, &old);
                    }
                    for key in present {
                        expect(connection, kind, &key, "new", size);
                        if expiry {
                            expect_seconds_left(connection, &key, 5000);
                        } else {
                            no_expiry(connection, &key);
                        }
                    }
                }
            }
        }
    });
}

fn check_onto_present(name: &str, command: &str, options: &str, reply: &[u8]) {
    on_connection(|connection| {
        for kind in TYPES {
            for other in TYPES {
                for expiry in [false, true] {
                    let old = format!("{name}-{kind}-{other}-{expiry}-old");
                    let new = format!("{name}-{kind}-{other}-{expiry}-new");
                    fill(connection, kind, &old, "new", 3);
                    fill(connection, other, &new, "replaced", 4);
                    expire(connection, if expiry { &old } else { &new }, 5000);
                    run(
                        connection,
                        &format!("{command} {old} {new}{options}"),
                        reply,
                    );
                    if reply == ZERO {
                        expect(connection, kind, &old, "new", 3);
                        expect(connection, other, &new, "replaced", 4);
                        let (with, without) = if expiry { (&old, &new) } else { (&new, &old) };
                        expect_seconds_left(connection, with, 5000);
                        no_expiry(connection, without);
                        continue;
                    }
                    expect(connection, kind, &new, "new", 3);
                    if expiry {
                        expect_seconds_left(connection, &new, 5000);
                    } else {
                        no_expiry(connection, &new);
                    }
                    if command == "COPY" {
                        expect(connection, kind, &old, "new", 3);
                    } else {
                        missing(connection, &old);
                    }
                }
            }
        }
    });
}

fn on_clients(work: impl Fn(&mut Connection, usize) + Sync) {
    scope(|scope| {
        for client in 0..CLIENTS {
            let work = &work;
            scope.spawn(move || on_connection(|connection| work(connection, client)));
        }
    });
}

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

#[test]
fn rename_of_every_type() {
    check_moved("rename", "RENAME", OK);
}

#[test]
fn renamenx_of_every_type() {
    check_moved("renamenx", "RENAMENX", ONE);
}

#[test]
fn copy_of_every_type() {
    check_moved("copy", "COPY", ONE);
}

#[test]
fn rename_onto_a_present_key() {
    check_onto_present("rename-onto", "RENAME", "", OK);
}

#[test]
fn renamenx_onto_a_present_key() {
    check_onto_present("renamenx-onto", "RENAMENX", "", ZERO);
}

#[test]
fn copy_onto_a_present_key() {
    check_onto_present("copy-onto", "COPY", "", ZERO);
}

#[test]
fn copy_with_replace_onto_a_present_key() {
    check_onto_present("replace-onto", "COPY", " REPLACE", ONE);
}

#[test]
fn large_values_replace_each_other() {
    on_connection(|connection| {
        for kind in TYPES {
            let (a, b) = (format!("large-{kind}-a"), format!("large-{kind}-b"));
            fill(connection, kind, &a, "new", 2000);
            fill(connection, kind, &b, "other", 1000);
            run(connection, &format!("COPY {a} {b} REPLACE"), ONE);
            expect(connection, kind, &b, "new", 2000);
            change(connection, kind, &a);
            run(connection, &format!("RENAME {b} {a}"), OK);
            expect(connection, kind, &a, "new", 2000);
            missing(connection, &b);
        }
    });
}

#[test]
fn onto_itself() {
    on_connection(|connection| {
        for kind in TYPES {
            let key = format!("itself-{kind}");
            fill(connection, kind, &key, "new", 3);
            expire(connection, &key, 5000);
            run(connection, &format!("RENAME {key} {key}"), OK);
            run(connection, &format!("RENAMENX {key} {key}"), ZERO);
            run(connection, &format!("COPY {key} {key}"), SAME);
            run(connection, &format!("COPY {key} {key} REPLACE"), SAME);
            expect(connection, kind, &key, "new", 3);
            expect_seconds_left(connection, &key, 5000);
        }
    });
}

#[test]
fn missing_keys() {
    check(&[
        ("SET no-old-target value EX 5000", OK),
        ("RENAME no-old no-old-target", NO_KEY),
        ("RENAMENX no-old no-old-target", NO_KEY),
        ("COPY no-old no-old-target", ZERO),
        ("COPY no-old no-old-target REPLACE", ZERO),
        ("GET no-old-target", b"$5\r\nvalue\r\n"),
        ("RENAME no-old no-old-2", NO_KEY),
        ("RENAMENX no-old no-old-2", NO_KEY),
        ("COPY no-old no-old-2", ZERO),
        ("RENAME no-old no-old", NO_KEY),
        ("RENAMENX no-old no-old", NO_KEY),
        ("COPY no-old no-old", SAME),
        ("EXISTS no-old no-old-2", ZERO),
    ]);
}

#[test]
fn expired_keys() {
    on_connection(|connection| {
        let steps: [(&str, &[u8], &[u8]); 8] = [
            ("RENAME expired target", NO_KEY, b"target"),
            ("RENAMENX expired target", NO_KEY, b"target"),
            ("RENAMENX expired expired", NO_KEY, b"target"),
            ("COPY expired target REPLACE", ZERO, b"target"),
            ("RENAME source expired", OK, b"source"),
            ("RENAMENX source expired", ONE, b"source"),
            ("COPY source expired", ONE, b"source"),
            ("COPY source expired REPLACE", ONE, b"source"),
        ];
        for (line, reply, value) in steps {
            run(connection, "SET target target", OK);
            run(connection, "SET source source", OK);
            run(connection, "SET expired old PX 1", OK);
            wait_until_gone(connection, "expired");
            run(connection, line, reply);
            if value == b"source" {
                get(connection, b"expired", &bulk(value));
                no_expiry(connection, "expired");
            } else {
                get(connection, b"target", &bulk(value));
                no_expiry(connection, "target");
                missing(connection, "expired");
            }
        }
    });
}

#[test]
fn the_expiry_of_a_replaced_key_is_forgotten() {
    on_connection(|connection| {
        for command in [
            "RENAME forget-old forget-new",
            "COPY forget-old forget-new REPLACE",
        ] {
            run(connection, "SET forget-old value", OK);
            run(connection, "SET forget-new other PX 30", OK);
            run(connection, "SET forget-later other PX 40", OK);
            run(
                connection,
                command,
                if command.starts_with('R') { OK } else { ONE },
            );
            wait_until_gone(connection, "forget-later");
            run(connection, "GET forget-new", &bulk(b"value"));
        }
    });
}

#[test]
fn a_new_key_with_the_old_name_has_no_expiry() {
    check(&[
        ("SET again value EX 5000", OK),
        ("RENAME again again-2", OK),
        ("TTL again", b":-2\r\n"),
        ("SET again other", OK),
        ("TTL again", NO_EXPIRY),
        ("PERSIST again-2", ONE),
        ("GET again-2", b"$5\r\nvalue\r\n"),
        ("GET again", b"$5\r\nother\r\n"),
    ]);
}

#[test]
fn a_copy_and_its_source_change_apart() {
    on_connection(|connection| {
        for kind in TYPES {
            for size in SIZES {
                let source = format!("apart-{kind}-{size}");
                let copy = format!("{source}-copy");
                let second = format!("{source}-second");
                fill(connection, kind, &source, "new", size);
                run(connection, &format!("COPY {source} {copy}"), ONE);
                run(connection, &format!("COPY {copy} {second}"), ONE);
                change(connection, kind, &source);
                expire(connection, &source, 5000);
                expect(connection, kind, &copy, "new", size);
                no_expiry(connection, &copy);
                run(connection, &format!("DEL {source}"), ONE);
                expect(connection, kind, &copy, "new", size);
                change(connection, kind, &copy);
                expect(connection, kind, &second, "new", size);
            }
        }
    });
}

#[test]
fn a_renamed_key_can_be_changed() {
    on_connection(|connection| {
        for kind in TYPES {
            for size in SIZES {
                let old = format!("change-{kind}-{size}");
                let new = format!("{old}-new");
                fill(connection, kind, &old, "old", size);
                run(connection, &format!("RENAME {old} {new}"), OK);
                fill(connection, kind, &old, "new", size);
                change(connection, kind, &old);
                expect(connection, kind, &new, "old", size);
                run(connection, &format!("DEL {old}"), ONE);
                expect(connection, kind, &new, "old", size);
            }
        }
    });
}

#[test]
fn empty_and_binary_names() {
    on_connection(|connection| {
        let names: [&[u8]; 4] = [b"binary\r\n\x00", b"", b"\xff\xfe", b"binary-end"];
        set(connection, names[0], b"\x00\r\n\xff");
        for pair in names.windows(2) {
            exchange(connection, &request(&[b"RENAME", pair[0], pair[1]]), OK);
            get(connection, pair[0], MISSING);
            get(connection, pair[1], &bulk(b"\x00\r\n\xff"));
            exchange(connection, &request(&[b"COPY", pair[1], pair[0]]), ONE);
            get(connection, pair[0], &bulk(b"\x00\r\n\xff"));
        }
    });
}

#[test]
fn small_letters() {
    check(&[
        ("SET small value", OK),
        ("rename small small-2", OK),
        ("renamenx small-2 small", ONE),
        ("copy small small-2", ONE),
        ("Copy small small-2 rePlace", ONE),
        ("COPY small small-2 replace REPLACE", ONE),
        ("GET small-2", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn renames_in_opposite_directions_lose_nothing() {
    on_connection(|connection| {
        for name in 0..NAMES {
            run(connection, &format!("SET ring-{name}-0 {name}"), OK);
        }
    });
    on_clients(|connection, client| {
        for round in 0..ROUNDS {
            for name in 0..NAMES {
                let from = round % 3;
                let to = (from + 1 + client % 2) % 3;
                let command = if client < 2 { "RENAME" } else { "RENAMENX" };
                let line = format!("{command} ring-{name}-{from} ring-{name}-{to}");
                let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
                connection.send(&request(&words));
                let reply = read_line(connection);
                assert!(
                    [if client < 2 { OK } else { ONE }, NO_KEY].contains(&&reply[..]),
                    "{line} was answered \"{}\"",
                    reply.escape_ascii()
                );
                run(connection, "MULTI", OK);
                run(
                    connection,
                    &format!("EXISTS ring-{name}-0 ring-{name}-1 ring-{name}-2"),
                    b"+QUEUED\r\n",
                );
                run(connection, "EXEC", b"*1\r\n:1\r\n");
            }
        }
    });
    on_connection(|connection| {
        for name in 0..NAMES {
            let values: Vec<_> = (0..3)
                .map(|place| {
                    let key = format!("ring-{name}-{place}");
                    connection.send(&request(&[b"EXISTS", key.as_bytes()]));
                    if connection.receive_exactly(4) == ONE {
                        get(
                            connection,
                            key.as_bytes(),
                            &bulk(name.to_string().as_bytes()),
                        );
                        1
                    } else {
                        0
                    }
                })
                .collect();
            assert_eq!(values.iter().sum::<i32>(), 1, "ring-{name}: {values:?}");
        }
    });
}

#[test]
fn copies_in_opposite_directions_finish() {
    on_connection(|connection| {
        for place in 0..3 {
            fill(connection, "list", &format!("cross-{place}"), "new", 200);
        }
    });
    on_clients(|connection, client| {
        for round in 0..ROUNDS {
            let from = round % 3;
            let to = (from + 1 + client % 2) % 3;
            let line = format!("COPY cross-{from} cross-{to} REPLACE");
            run(connection, &line, ONE);
            run(connection, &format!("LLEN cross-{to}"), b":200\r\n");
        }
    });
    on_connection(|connection| {
        for place in 0..3 {
            expect(connection, "list", &format!("cross-{place}"), "new", 200);
        }
    });
}
