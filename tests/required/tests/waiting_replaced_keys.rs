use support::{
    Connection, OK, array, bulk, exchange, expect_list, on_connections, request, run, start_server,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";

#[derive(Clone, Copy, PartialEq)]
enum Way {
    OneByOne,
    InTransaction,
    WithoutAnotherType,
}

const REPLACED: [Way; 2] = [Way::OneByOne, Way::InTransaction];

struct Kind {
    waiting: &'static [&'static str],
    add: &'static str,
    fresh: &'static str,
}

const LISTS: Kind = Kind {
    waiting: &[
        "BLPOP KEY 0",
        "BLMOVE KEY KEY-target LEFT RIGHT 0",
        "BLMPOP 0 1 KEY LEFT",
    ],
    add: "RPUSH KEY-source m",
    fresh: "RPUSH KEY fresh",
};

const SORTED_SETS: Kind = Kind {
    waiting: &["BZPOPMIN KEY 0", "BZPOPMAX KEY 0", "BZMPOP 0 1 KEY MIN"],
    add: "ZADD KEY-source 1 m",
    fresh: "ZADD KEY 1 fresh",
};

fn popped(waiting: &str, key: &str, member: &str, score: &str) -> Vec<u8> {
    match waiting.split(' ').next().unwrap() {
        "BLPOP" => array(&[key, member]),
        "BLMOVE" => bulk(member.as_bytes()),
        "BLMPOP" => [b"*2\r\n", &*bulk(key.as_bytes()), &array(&[member])].concat(),
        "BZMPOP" => {
            let pair = array(&[member, score]);
            [b"*2\r\n", &*bulk(key.as_bytes()), b"*1\r\n", &pair].concat()
        }
        _ => array(&[key, member, score]),
    }
}

fn start_waiting(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_nothing_more();
}

fn change(connection: &mut Connection, way: Way, steps: &[(Vec<u8>, &[u8])]) {
    if way != Way::InTransaction {
        for (request, reply) in steps {
            exchange(connection, request, reply);
        }
        return;
    }
    run(connection, "MULTI", OK);
    for (request, _) in steps {
        exchange(connection, request, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn read_bulk(connection: &mut Connection, request: &[u8]) -> Vec<u8> {
    connection.send(request);
    let length = read_line(connection)[1..].trim_end().parse().unwrap();
    let bytes = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    bytes
}

struct Scene<'a> {
    kind: &'a Kind,
    waiting: &'a str,
    key: String,
    score: String,
}

impl Scene<'_> {
    fn words(&self, line: &str) -> Vec<u8> {
        let line = line.replace("KEY", &self.key);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        request(&words)
    }

    fn step(&self, connection: &mut Connection, line: &str, reply: &[u8]) {
        exchange(connection, &self.words(line), reply);
    }

    fn expect_whole(&self, connection: &mut Connection) {
        if self.waiting.starts_with("BL") {
            expect_list(connection, self.key.as_bytes(), &["m"]);
        } else {
            let whole = array(&["m", &self.score]);
            self.step(connection, "ZRANGE KEY 0 -1 WITHSCORES", &whole);
        }
    }

    fn expect_popped(&self, waiting: &mut Connection, other: &mut Connection, member: &str) {
        let score = if member == "m" { &self.score } else { "1" };
        waiting.expect_reply(&popped(self.waiting, &self.key, member, score));
        self.step(other, "EXISTS KEY", b":0\r\n");
    }

    fn expect_still_waiting(&self, waiting: &mut Connection, other: &mut Connection) {
        waiting.expect_nothing_more();
        self.expect_whole(other);
        self.step(other, "DEL KEY", ONE);
        self.step(other, self.kind.fresh, ONE);
        self.expect_popped(waiting, other, "fresh");
    }
}

fn check_replaced(
    name: &str,
    kind: &Kind,
    (way, wakes): (Way, bool),
    another_type: &str,
    replacing: &[(&str, &[u8])],
) {
    for (number, line) in kind.waiting.iter().enumerate() {
        on_connections(2, |connections| {
            let [waiting, other] = connections else {
                unreachable!()
            };
            let mut scene = Scene {
                kind,
                waiting: line,
                key: format!("{name}-{number}-{}", way as u8),
                score: "1".into(),
            };
            scene.step(other, kind.add, ONE);
            scene.step(other, "GEOADD KEY-places 1 1 m", ONE);
            if replacing[0].0.starts_with("GEO") {
                let elsewhere = replacing[0].0.replace("KEY ", "KEY-elsewhere ");
                let elsewhere = match elsewhere.strip_suffix("KEY") {
                    Some(start) => format!("{start}KEY-elsewhere"),
                    None => elsewhere,
                };
                scene.step(other, &elsewhere, ONE);
                let score = read_bulk(other, &scene.words("ZSCORE KEY-elsewhere m"));
                scene.score = String::from_utf8(score).unwrap();
            }
            let dump = read_bulk(other, &scene.words("DUMP KEY-source"));
            let mut steps = Vec::new();
            if way != Way::WithoutAnotherType {
                let reply = match another_type.split(' ').next().unwrap() {
                    "SET" => OK,
                    "XADD" => b"$3\r\n1-0\r\n",
                    _ => ONE,
                };
                steps.push((scene.words(another_type), reply));
            }
            for (line, reply) in replacing {
                let request = if line.starts_with("RESTORE") {
                    let key = scene.key.as_bytes();
                    request(&[b"RESTORE", key, b"0", &dump, b"REPLACE"])
                } else {
                    scene.words(line)
                };
                steps.push((request, *reply));
            }
            start_waiting(waiting, &line.replace("KEY", &scene.key));
            change(other, way, &steps);
            if wakes {
                scene.expect_popped(waiting, other, "m");
            } else {
                scene.expect_still_waiting(waiting, other);
            }
        });
    }
}

fn check_stored(name: &str, kind: &Kind, line: &str) {
    for way in REPLACED {
        check_replaced(name, kind, (way, false), "SADD KEY a", &[(line, ONE)]);
    }
    let way = (Way::WithoutAnotherType, true);
    check_replaced(name, kind, way, "", &[(line, ONE)]);
}

fn check_wakes(name: &str, kind: &Kind, replacing: &[(&str, &[u8])]) {
    for way in REPLACED {
        check_replaced(name, kind, (way, true), "SADD KEY a", replacing);
    }
}

fn check_wakes_both(name: &str, replacing: &[(&str, &[u8])]) {
    check_wakes(&format!("{name}-list"), &LISTS, replacing);
    check_wakes(&format!("{name}-sorted-set"), &SORTED_SETS, replacing);
}

#[test]
fn a_union_over_the_replaced_set_does_not_wake() {
    for way in REPLACED {
        for (number, line) in SORTED_SETS.waiting.iter().enumerate() {
            on_connections(2, |connections| {
                let [waiting, other] = connections else {
                    unreachable!()
                };
                let scene = Scene {
                    kind: &SORTED_SETS,
                    waiting: line,
                    key: format!("union-itself-{number}-{}", way as u8),
                    score: "1".into(),
                };
                let steps = [
                    (scene.words("SADD KEY m"), ONE),
                    (scene.words("ZUNIONSTORE KEY 1 KEY"), ONE),
                ];
                start_waiting(waiting, &line.replace("KEY", &scene.key));
                change(other, way, &steps);
                scene.expect_still_waiting(waiting, other);
            });
        }
    }
}

#[test]
fn union_wakes_only_when_the_key_had_no_other_type() {
    check_stored("union", &SORTED_SETS, "ZUNIONSTORE KEY 1 KEY-source");
}

#[test]
fn intersection_wakes_only_when_the_key_had_no_other_type() {
    check_stored("intersection", &SORTED_SETS, "ZINTERSTORE KEY 1 KEY-source");
}

#[test]
fn difference_wakes_only_when_the_key_had_no_other_type() {
    check_stored("difference", &SORTED_SETS, "ZDIFFSTORE KEY 1 KEY-source");
}

#[test]
fn stored_range_wakes_only_when_the_key_had_no_other_type() {
    check_stored(
        "stored-range",
        &SORTED_SETS,
        "ZRANGESTORE KEY KEY-source 0 -1",
    );
}

#[test]
fn georadius_store_wakes_only_when_the_key_had_no_other_type() {
    check_stored(
        "georadius-store",
        &SORTED_SETS,
        "GEORADIUS KEY-places 1 1 9 km STORE KEY",
    );
}

#[test]
fn georadius_storedist_wakes_only_when_the_key_had_no_other_type() {
    check_stored(
        "georadius-storedist",
        &SORTED_SETS,
        "GEORADIUS KEY-places 1 1 9 km STOREDIST KEY",
    );
}

#[test]
fn geosearchstore_wakes_only_when_the_key_had_no_other_type() {
    check_stored(
        "geosearchstore",
        &SORTED_SETS,
        "GEOSEARCHSTORE KEY KEY-places FROMLONLAT 1 1 BYRADIUS 9 km",
    );
}

#[test]
fn geosearchstore_with_distances_wakes_only_when_the_key_had_no_other_type() {
    check_stored(
        "geosearchstore-with-distances",
        &SORTED_SETS,
        "GEOSEARCHSTORE KEY KEY-places FROMLONLAT 1 1 BYRADIUS 9 km STOREDIST",
    );
}

#[test]
fn stored_sort_wakes_only_when_the_key_had_no_other_type() {
    check_stored("stored-sort", &LISTS, "SORT KEY-source ALPHA STORE KEY");
}

#[test]
fn rename_of_another_type_wakes() {
    check_wakes_both("rename", &[("RENAME KEY-source KEY", OK)]);
}

#[test]
fn copy_replace_of_another_type_wakes() {
    check_wakes_both("copy-replace", &[("COPY KEY-source KEY REPLACE", ONE)]);
}

#[test]
fn restore_replace_of_another_type_wakes() {
    check_wakes_both("restore-replace", &[("RESTORE", OK)]);
}

#[test]
fn a_push_after_del_of_another_type_wakes() {
    let push: [(&str, &[u8]); 2] = [("DEL KEY", ONE), ("RPUSH KEY m", ONE)];
    check_wakes("del-list", &LISTS, &push);
    let add: [(&str, &[u8]); 2] = [("DEL KEY", ONE), ("ZADD KEY 1 m", ONE)];
    check_wakes("del-sorted-set", &SORTED_SETS, &add);
}

#[test]
fn a_stored_result_over_any_other_type_does_not_wake() {
    let store_union: [(&str, &[u8]); 1] = [("ZUNIONSTORE KEY 1 KEY-source", ONE)];
    let store_sort: [(&str, &[u8]); 1] = [("SORT KEY-source ALPHA STORE KEY", ONE)];
    let way = (Way::InTransaction, false);
    for (name, line) in [
        ("string", "SET KEY a"),
        ("hash", "HSET KEY a 1"),
        ("stream", "XADD KEY 1-0 a 1"),
    ] {
        let list = format!("over-{name}-list");
        check_replaced(&list, &LISTS, way, line, &store_sort);
        let sorted_set = format!("over-{name}-sorted-set");
        check_replaced(&sorted_set, &SORTED_SETS, way, line, &store_union);
    }
    let way = (Way::OneByOne, false);
    check_replaced("over-list", &SORTED_SETS, way, "RPUSH KEY a", &store_union);
    check_replaced("over-sorted-set", &LISTS, way, "ZADD KEY 1 a", &store_sort);
}

#[test]
fn a_transaction_over_a_type_others_wait_for_wakes_only_while_they_wait() {
    let server = start_server();
    for (kind, first, store, elsewhere) in [
        (
            &LISTS,
            "ZADD KEY 1 a",
            "SORT KEY-source ALPHA STORE KEY",
            "BZPOPMIN elsewhere 0",
        ),
        (
            &SORTED_SETS,
            "RPUSH KEY a",
            "ZUNIONSTORE KEY 1 KEY-source",
            "BLPOP elsewhere 0",
        ),
    ] {
        for (number, line) in kind.waiting.iter().enumerate() {
            let scene = |others: &str| Scene {
                kind,
                waiting: line,
                key: format!("{others}-{}-{number}", &line[..2]),
                score: "1".into(),
            };
            let (alone, together) = (scene("alone"), scene("together"));
            let mut other = server.connect("other: ");
            let mut waiting = server.connect("waiting alone: ");
            alone.step(&mut other, kind.add, ONE);
            start_waiting(&mut waiting, &line.replace("KEY", &alone.key));
            let steps = [(alone.words(first), ONE), (alone.words(store), ONE)];
            change(&mut other, Way::InTransaction, &steps);
            alone.expect_still_waiting(&mut waiting, &mut other);

            let mut third = server.connect("waiting elsewhere: ");
            start_waiting(&mut third, elsewhere);
            together.step(&mut other, kind.add, ONE);
            start_waiting(&mut waiting, &line.replace("KEY", &together.key));
            let steps = [(together.words(first), ONE), (together.words(store), ONE)];
            change(&mut other, Way::InTransaction, &steps);
            together.expect_popped(&mut waiting, &mut other, "m");
            third.expect_nothing_more();
            let add = if elsewhere.starts_with("BZ") {
                "ZADD elsewhere 1 m"
            } else {
                "RPUSH elsewhere m"
            };
            run(&mut other, add, ONE);
            third.expect_reply(&popped(elsewhere, "elsewhere", "m", "1"));
        }
    }
}

#[test]
fn adding_to_the_key_that_woke_nobody_still_wakes_nobody() {
    for (kind, store, add) in [
        (&LISTS, "SORT KEY-source ALPHA STORE KEY", "RPUSH KEY n"),
        (&SORTED_SETS, "ZUNIONSTORE KEY 1 KEY-source", "ZADD KEY 2 n"),
    ] {
        for (number, line) in kind.waiting.iter().enumerate() {
            on_connections(2, |connections| {
                let [waiting, other] = connections else {
                    unreachable!()
                };
                let scene = Scene {
                    kind,
                    waiting: line,
                    key: format!("added-{}-{number}", &line[..2]),
                    score: "1".into(),
                };
                scene.step(other, kind.add, ONE);
                start_waiting(waiting, &line.replace("KEY", &scene.key));
                scene.step(other, "SADD KEY a", ONE);
                scene.step(other, store, ONE);
                let length: &[u8] = if add.starts_with('R') { b":2\r\n" } else { ONE };
                scene.step(other, add, length);
                waiting.expect_nothing_more();
                scene.step(other, "DEL KEY", ONE);
                scene.step(other, kind.fresh, ONE);
                scene.expect_popped(waiting, other, "fresh");
            });
        }
    }
}
