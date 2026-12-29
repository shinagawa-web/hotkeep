use std::thread::scope;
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
const WAKES: [(Way, bool); 2] = [(Way::OneByOne, true), (Way::InTransaction, true)];

type Steps = Vec<(Vec<u8>, &'static [u8])>;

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

fn expect_silence(connections: &mut [Connection]) {
    scope(|scope| {
        for connection in connections {
            scope.spawn(|| connection.expect_nothing_more());
        }
    });
}

fn start_waiting(connections: &mut [Connection], scenes: &[Scene]) {
    for (connection, scene) in connections.iter_mut().zip(scenes) {
        connection.send(&scene.words(scene.waiting));
    }
    expect_silence(connections);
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

impl Kind {
    fn scenes(&self, name: &str) -> Vec<Scene<'_>> {
        let lines = self.waiting.iter().enumerate();
        lines
            .map(|(number, line)| Scene {
                kind: self,
                waiting: line,
                key: format!("{name}-{}-{number}", &line[..2]),
                score: "1".into(),
            })
            .collect()
    }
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

    fn expect_not_woken(&self, waiting: &mut Connection, other: &mut Connection) {
        self.expect_whole(other);
        self.step(other, "DEL KEY", ONE);
        self.step(other, self.kind.fresh, ONE);
        self.expect_popped(waiting, other, "fresh");
    }
}

fn expect_still_waiting(waiting: &mut [Connection], scenes: &[Scene], other: &mut Connection) {
    expect_silence(waiting);
    for (connection, scene) in waiting.iter_mut().zip(scenes) {
        scene.expect_not_woken(connection, other);
    }
}

fn prepare_replaced<'a>(
    other: &mut Connection,
    mut scene: Scene<'a>,
    way: Way,
    another_type: &str,
    replacing: &[(&str, &'static [u8])],
) -> (Scene<'a>, Steps) {
    scene.step(other, scene.kind.add, ONE);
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
    (scene, steps)
}

fn check_replaced(
    name: &str,
    kind: &Kind,
    ways: &[(Way, bool)],
    another_type: &str,
    replacing: &[(&str, &'static [u8])],
) {
    let count = kind.waiting.len();
    on_connections(ways.len() * count + 1, |connections| {
        let (other, waiting) = connections.split_first_mut().unwrap();
        let mut scenes = Vec::new();
        let mut changes = Vec::new();
        for (way, _) in ways {
            for (number, line) in kind.waiting.iter().enumerate() {
                let scene = Scene {
                    kind,
                    waiting: line,
                    key: format!("{name}-{number}-{}", *way as u8),
                    score: "1".into(),
                };
                let (scene, steps) = prepare_replaced(other, scene, *way, another_type, replacing);
                scenes.push(scene);
                changes.push((*way, steps));
            }
        }
        start_waiting(waiting, &scenes);
        for (way, steps) in &changes {
            change(other, *way, steps);
        }
        let groups = waiting.chunks_mut(count).zip(scenes.chunks(count));
        for ((_, wakes), (waiting, scenes)) in ways.iter().zip(groups) {
            if *wakes {
                for (connection, scene) in waiting.iter_mut().zip(scenes) {
                    scene.expect_popped(connection, other, "m");
                }
            }
        }
        let groups = waiting.chunks_mut(count).zip(scenes.chunks(count));
        for ((_, wakes), (waiting, scenes)) in ways.iter().zip(groups) {
            if !wakes {
                expect_still_waiting(waiting, scenes, other);
            }
        }
    });
}

fn check_stored(name: &str, kind: &Kind, line: &str) {
    let ways = [
        (Way::OneByOne, false),
        (Way::InTransaction, false),
        (Way::WithoutAnotherType, true),
    ];
    check_replaced(name, kind, &ways, "SADD KEY a", &[(line, ONE)]);
}

fn check_wakes(name: &str, kind: &Kind, replacing: &[(&str, &'static [u8])]) {
    check_replaced(name, kind, &WAKES, "SADD KEY a", replacing);
}

fn check_wakes_both(name: &str, replacing: &[(&str, &'static [u8])]) {
    check_wakes(&format!("{name}-list"), &LISTS, replacing);
    check_wakes(&format!("{name}-sorted-set"), &SORTED_SETS, replacing);
}

#[test]
fn a_union_over_the_replaced_set_does_not_wake() {
    scope(|scope| {
        for way in REPLACED {
            scope.spawn(move || {
                let scenes = SORTED_SETS.scenes(&format!("union-itself-{}", way as u8));
                on_connections(scenes.len() + 1, |connections| {
                    let (other, waiting) = connections.split_first_mut().unwrap();
                    start_waiting(waiting, &scenes);
                    for scene in &scenes {
                        let steps = [
                            (scene.words("SADD KEY m"), ONE),
                            (scene.words("ZUNIONSTORE KEY 1 KEY"), ONE),
                        ];
                        change(other, way, &steps);
                    }
                    expect_still_waiting(waiting, &scenes, other);
                });
            });
        }
    });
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
    let in_transaction = [(Way::InTransaction, false)];
    let one_by_one = [(Way::OneByOne, false)];
    scope(|scope| {
        for (name, line) in [
            ("string", "SET KEY a"),
            ("hash", "HSET KEY a 1"),
            ("stream", "XADD KEY 1-0 a 1"),
        ] {
            scope.spawn(move || {
                let list = format!("over-{name}-list");
                check_replaced(&list, &LISTS, &in_transaction, line, &store_sort);
            });
            scope.spawn(move || {
                let sorted_set = format!("over-{name}-sorted-set");
                check_replaced(
                    &sorted_set,
                    &SORTED_SETS,
                    &in_transaction,
                    line,
                    &store_union,
                );
            });
        }
        scope.spawn(|| {
            let line = "RPUSH KEY a";
            check_replaced("over-list", &SORTED_SETS, &one_by_one, line, &store_union);
        });
        scope.spawn(|| {
            let line = "ZADD KEY 1 a";
            check_replaced("over-sorted-set", &LISTS, &one_by_one, line, &store_sort);
        });
    });
}

#[test]
fn a_transaction_over_a_type_others_wait_for_wakes_only_while_they_wait() {
    let server = start_server();
    let connect = |name: &str| -> Vec<_> {
        let numbers = 0..LISTS.waiting.len();
        numbers
            .map(|number| server.connect(&format!("{name} {number}: ")))
            .collect()
    };
    for (kind, first, store, elsewhere) in [
        (
            &LISTS,
            "ZADD KEY 1 a",
            "SORT KEY-source ALPHA STORE KEY",
            "BZPOPMIN KEY 0",
        ),
        (
            &SORTED_SETS,
            "RPUSH KEY a",
            "ZUNIONSTORE KEY 1 KEY-source",
            "BLPOP KEY 0",
        ),
    ] {
        let mut other = server.connect("other: ");
        let mut waiting = connect("waiting");
        let alone = kind.scenes("alone");
        for scene in &alone {
            scene.step(&mut other, kind.add, ONE);
        }
        start_waiting(&mut waiting, &alone);
        for scene in &alone {
            let steps = [(scene.words(first), ONE), (scene.words(store), ONE)];
            change(&mut other, Way::InTransaction, &steps);
        }
        expect_still_waiting(&mut waiting, &alone, &mut other);

        let mut third = connect("waiting elsewhere");
        let mut others = kind.scenes("elsewhere");
        for scene in &mut others {
            scene.waiting = elsewhere;
        }
        start_waiting(&mut third, &others);
        let together = kind.scenes("together");
        for scene in &together {
            scene.step(&mut other, kind.add, ONE);
        }
        start_waiting(&mut waiting, &together);
        for (scene, connection) in together.iter().zip(&mut waiting) {
            let steps = [(scene.words(first), ONE), (scene.words(store), ONE)];
            change(&mut other, Way::InTransaction, &steps);
            scene.expect_popped(connection, &mut other, "m");
        }
        expect_silence(&mut third);
        let add = if elsewhere.starts_with("BZ") {
            "ZADD KEY 1 m"
        } else {
            "RPUSH KEY m"
        };
        for (scene, connection) in others.iter().zip(&mut third) {
            scene.step(&mut other, add, ONE);
            connection.expect_reply(&popped(elsewhere, &scene.key, "m", "1"));
        }
    }
}

#[test]
fn adding_to_the_key_that_woke_nobody_still_wakes_nobody() {
    scope(|scope| {
        for (kind, store, add) in [
            (&LISTS, "SORT KEY-source ALPHA STORE KEY", "RPUSH KEY n"),
            (&SORTED_SETS, "ZUNIONSTORE KEY 1 KEY-source", "ZADD KEY 2 n"),
        ] {
            scope.spawn(move || {
                let scenes = kind.scenes("added");
                on_connections(scenes.len() + 1, |connections| {
                    let (other, waiting) = connections.split_first_mut().unwrap();
                    for scene in &scenes {
                        scene.step(other, kind.add, ONE);
                    }
                    start_waiting(waiting, &scenes);
                    let length: &[u8] = if add.starts_with('R') { b":2\r\n" } else { ONE };
                    for scene in &scenes {
                        scene.step(other, "SADD KEY a", ONE);
                        scene.step(other, store, ONE);
                        scene.step(other, add, length);
                    }
                    expect_silence(waiting);
                    for (scene, connection) in scenes.iter().zip(waiting) {
                        scene.step(other, "DEL KEY", ONE);
                        scene.step(other, kind.fresh, ONE);
                        scene.expect_popped(connection, other, "fresh");
                    }
                });
            });
        }
    });
}
