use support::{
    Connection, OK, array, bulk, check, expect_members, on_connection, on_connections, request,
    run, set,
};

const PLACES: [&str; 3] = ["Catania", "Agrigento", "Palermo"];
const HASHES: [&str; 3] = ["3479447370796909", "3479030013248308", "3479099956230698"];
const NONE: &[u8] = b"*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_MEMBER: &[u8] = b"-ERR member nobody does not exist\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_AN_INTEGER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const RADIUS: &[u8] = b"-ERR need numeric radius\r\n";
const NEGATIVE: &[u8] = b"-ERR radius cannot be negative\r\n";
const UNIT: &[u8] = b"-ERR unsupported unit provided. please use M, KM, FT, MI\r\n";
const COUNT: &[u8] = b"-ERR COUNT must be > 0\r\n";
const ANY: &[u8] = b"-ERR the ANY argument requires COUNT argument\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const STORE_WITH: &[u8] = b"-ERR STORE option in GEORADIUS is not compatible with WITHDIST, WITHHASH and WITHCOORD options\r\n";

fn add_places(connection: &mut Connection, key: &str) {
    let line = format!(
        "GEOADD {key} 13.361389 38.115556 Palermo 15.087269 37.502669 Catania 13.583333 37.316667 Agrigento"
    );
    run(connection, &line, b":3\r\n");
}

fn searches(key: &str) -> [String; 4] {
    [
        format!("GEORADIUS {key} 15 37"),
        format!("GEORADIUS_RO {key} 15 37"),
        format!("GEORADIUSBYMEMBER {key} Catania"),
        format!("georadiusbymember_ro {key} Catania"),
    ]
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').collect();
    connection.send(&array(&words));
}

fn expect_places(connection: &mut Connection, line: &str, places: &[&str]) {
    send(connection, line);
    let start = format!("*{}\r\n", places.len());
    expect_members(connection, start.as_bytes(), places);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_until(connection: &mut Connection, end: &str) -> Vec<String> {
    connection.send(&request(&[b"PING", end.as_bytes()]));
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != end) {
        lines.push(read_line(connection));
    }
    lines
}

fn expect_distances(connection: &mut Connection, key: &str, places: &[(&str, &str)]) {
    run(
        connection,
        &format!("ZCARD {key}"),
        format!(":{}\r\n", places.len()).as_bytes(),
    );
    for (place, expected) in places {
        send(connection, &format!("ZSCORE {key} {place}"));
        read_line(connection);
        let distance: f64 = read_line(connection).parse().unwrap();
        assert_eq!(format!("{distance:.4}"), *expected, "{place} in {key}");
    }
}

fn expect_hashes(connection: &mut Connection, key: &str) {
    let scores = [
        PLACES[1], HASHES[1], PLACES[2], HASHES[2], PLACES[0], HASHES[0],
    ];
    run(
        connection,
        &format!("ZRANGE {key} 0 -1 WITHSCORES"),
        &array(&scores),
    );
}

fn check_details(key: &str, three: bool) {
    let number = |text: &str| {
        if three {
            format!(",{text}\r\n").into_bytes()
        } else {
            bulk(text.as_bytes())
        }
    };
    let coordinates = [
        ("15.08726745843887329", "37.50266842333162032"),
        ("13.5833314061164856", "37.31666804993816555"),
    ];
    on_connection(|connection| {
        if three {
            send(connection, "HELLO 3");
            read_until(connection, "end of hello");
        }
        add_places(connection, key);
        for (search, distances) in searches(key).iter().zip([
            ["56.4413", "130.4235"],
            ["56.4413", "130.4235"],
            ["0.0000", "134.4697"],
            ["0.0000", "134.4697"],
        ]) {
            let mut all = b"*2\r\n".to_vec();
            let mut hashes = all.clone();
            for place in 0..2 {
                let name = bulk(PLACES[place].as_bytes());
                let hash = format!(":{}\r\n", HASHES[place]).into_bytes();
                all.extend(b"*4\r\n");
                all.extend(&name);
                all.extend(bulk(distances[place].as_bytes()));
                all.extend(&hash);
                all.extend(b"*2\r\n");
                all.extend(number(coordinates[place].0));
                all.extend(number(coordinates[place].1));
                hashes.extend(b"*2\r\n");
                hashes.extend(name);
                hashes.extend(hash);
            }
            for options in [
                "WITHCOORD WITHDIST WITHHASH ASC COUNT 2",
                "count 2 withhash asc withcoord withdist",
            ] {
                run(connection, &format!("{search} 200 km {options}"), &all);
            }
            let line = format!("{search} 200 km WITHHASH COUNT 2 ASC");
            run(connection, &line, &hashes);
        }
    });
}

#[test]
fn searches_with_each_form() {
    on_connection(|connection| {
        add_places(connection, "forms");
        let mut far_first = PLACES;
        far_first.reverse();
        for search in searches("forms") {
            expect_places(connection, &format!("{search} 200 km"), &PLACES);
            expect_places(connection, &format!("{search} 140 km"), &PLACES[..2]);
            for (order, places) in [
                ("ASC", PLACES),
                ("desc", far_first),
                ("ASC DESC", far_first),
            ] {
                let line = format!("{search} 200 km {order}");
                run(connection, &line, &array(&places));
            }
        }
    });
}

#[test]
fn measures_in_each_unit() {
    on_connection(|connection| {
        add_places(connection, "units");
        for (short, long, distance) in [
            ("56441 m", "56442 m", "56441.2579"),
            ("56.4 km", "56.5 KM", "56.4413"),
            ("35.0 mi", "35.1 mi", "35.0711"),
            ("185100 ft", "185200 Ft", "185174.7305"),
        ] {
            for form in ["GEORADIUS", "GEORADIUS_RO"] {
                run(connection, &format!("{form} units 15 37 {short}"), NONE);
                let mut reply = b"*1\r\n".to_vec();
                reply.extend(array(&["Catania", distance]));
                let line = format!("{form} units 15 37 {long} WITHDIST");
                run(connection, &line, &reply);
            }
        }
    });
}

#[test]
fn limits_the_count() {
    on_connection(|connection| {
        add_places(connection, "count");
        for search in searches("count") {
            for (options, places) in [
                ("COUNT 1", &PLACES[..1]),
                ("COUNT 2", &PLACES[..2]),
                ("COUNT 1 COUNT 2", &PLACES[..2]),
                ("COUNT 1 DESC", &PLACES[2..]),
                ("COUNT 9", &PLACES),
                ("COUNT 9 ANY", &PLACES),
            ] {
                expect_places(connection, &format!("{search} 200 km {options}"), places);
            }
            for options in ["COUNT 1 ANY", "ANY COUNT 1", "COUNT 1 ASC ANY"] {
                send(connection, &format!("{search} 200 km {options}"));
                connection.expect_reply(b"*1\r\n");
                read_line(connection);
                let place = read_line(connection);
                assert!(PLACES.contains(&place.as_str()), "{options}: {place}");
            }
            let line = format!("{search} 200 km COUNT 3 ANY ASC");
            run(connection, &line, &array(&PLACES));
        }
    });
}

#[test]
fn gives_all_details() {
    check_details("details", false);
}

#[test]
fn gives_all_details_in_resp3() {
    check_details("details-3", true);
}

#[test]
fn stores_places_and_distances() {
    on_connection(|connection| {
        add_places(connection, "stored");
        let [radius, _, member, _] = searches("stored");
        for (search, distances) in [
            (radius, ["56.4413", "130.4235", "190.4424"]),
            (member, ["0.0000", "134.4697", "166.2742"]),
        ] {
            run(connection, "DEL stored-new", b":0\r\n");
            let line = format!("{search} 200 km STORE stored-new");
            run(connection, &line, b":3\r\n");
            expect_hashes(connection, "stored-new");
            run(connection, "SET stored-old text EX 100", OK);
            let line = format!("{search} 200 km storedist stored-old");
            run(connection, &line, b":3\r\n");
            run(connection, "TTL stored-old", b":-1\r\n");
            let places: Vec<_> = PLACES.into_iter().zip(distances).collect();
            expect_distances(connection, "stored-old", &places);
            let line = format!("{search} 200 km STOREDIST stored-new DESC COUNT 1");
            run(connection, &line, b":1\r\n");
            expect_distances(connection, "stored-new", &places[2..]);
            run(connection, "DEL stored-new", b":1\r\n");
        }
        run(
            connection,
            "GEORADIUS stored 15 37 40 mi STOREDIST stored",
            b":1\r\n",
        );
        expect_distances(connection, "stored", &[("Catania", "35.0711")]);
    });
}

#[test]
fn removes_the_target_when_nothing_is_found() {
    on_connection(|connection| {
        add_places(connection, "empty");
        for search in [
            "GEORADIUS empty 15 37 1 m",
            "GEORADIUS empty-none 15 37 200 km",
            "GEORADIUSBYMEMBER empty-none Catania 200 km",
        ] {
            for option in ["STORE", "STOREDIST"] {
                set(connection, b"empty-target", b"text");
                let line = format!("{search} {option} empty-target");
                run(connection, &line, b":0\r\n");
                run(connection, "EXISTS empty-target", b":0\r\n");
                run(connection, &line, b":0\r\n");
            }
        }
        set(connection, b"empty-target", b"text");
        run(
            connection,
            "GEORADIUSBYMEMBER empty nobody 200 km STORE empty-target",
            NO_MEMBER,
        );
        run(connection, "GET empty-target", &bulk(b"text"));
    });
}

#[test]
fn takes_the_last_of_two_targets() {
    on_connection(|connection| {
        add_places(connection, "two");
        for search in ["GEORADIUS two 15 37", "GEORADIUSBYMEMBER two Catania"] {
            for options in ["STOREDIST two-a STORE two-b", "STORE two-a STORE two-b"] {
                run(connection, &format!("{search} 200 km {options}"), b":3\r\n");
                expect_hashes(connection, "two-b");
                run(connection, "DEL two-a", b":0\r\n");
                run(connection, "DEL two-b", b":1\r\n");
            }
        }
        run(
            connection,
            "GEORADIUS two 15 37 100 km STORE two-a STOREDIST two-b",
            b":1\r\n",
        );
        run(connection, "EXISTS two-a", b":0\r\n");
        expect_distances(connection, "two-b", &[("Catania", "56.4413")]);
    });
}

#[test]
fn refuses_to_store() {
    on_connection(|connection| {
        add_places(connection, "refused");
        let [radius, radius_only, member, member_only] = searches("refused");
        for option in ["STORE", "STOREDIST"] {
            for search in [&radius_only, &member_only] {
                let line = format!("{search} 200 km {option} refused-target");
                run(connection, &line, SYNTAX);
            }
            for search in [&radius, &member, "GEORADIUS refused-none 15 37"] {
                for detail in ["WITHDIST", "WITHHASH", "WITHCOORD"] {
                    let line = format!("{search} 200 km {option} refused-target {detail}");
                    run(connection, &line, STORE_WITH);
                }
                run(connection, &format!("{search} 200 km {option}"), SYNTAX);
            }
        }
        run(connection, "EXISTS refused-target", b":0\r\n");
    });
}

#[test]
fn stores_in_transactions_and_changes_watched_targets() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        add_places(first, "watched");
        for (line, reply, changes) in [
            ("200 km STORE watched-target", b":3\r\n", true),
            ("200 km STOREDIST watched-target", b":3\r\n", true),
            ("1 m STORE watched-target", b":0\r\n", true),
            ("1 m STORE watched-target", b":0\r\n", false),
        ] {
            run(first, "WATCH watched-target", OK);
            run(second, &format!("GEORADIUS watched 15 37 {line}"), reply);
            run(first, "MULTI", OK);
            run(first, "PING", QUEUED);
            let reply: &[u8] = if changes {
                b"*-1\r\n"
            } else {
                b"*1\r\n+PONG\r\n"
            };
            run(first, "EXEC", reply);
        }
        run(first, "MULTI", OK);
        for line in [
            "GEORADIUS watched 15 37 200 km STORE watched-target",
            "ZCARD watched-target",
            "GEORADIUS_RO watched 15 37 200 km STORE watched-target",
            "GEORADIUSBYMEMBER watched Catania 0 m STOREDIST watched-target",
            "ZRANGE watched-target 0 -1 WITHSCORES",
        ] {
            run(first, line, QUEUED);
        }
        let mut reply = b"*5\r\n:3\r\n:3\r\n".to_vec();
        reply.extend(SYNTAX);
        reply.extend(b":1\r\n");
        reply.extend(array(&["Catania", "0"]));
        run(first, "EXEC", &reply);
    });
}

#[test]
fn answers_missing_keys_and_wrong_requests() {
    on_connection(|connection| {
        add_places(connection, "wrong");
        set(connection, b"wrong-text", b"text");
        for search in searches("wrong") {
            for (rest, reply) in [
                ("x km", RADIUS),
                ("nan km", RADIUS),
                ("-1 km", NEGATIVE),
                ("1 yards", UNIT),
                ("1 km NEAR", SYNTAX),
                ("1 km COUNT", SYNTAX),
                ("1 km COUNT x", NOT_AN_INTEGER),
                ("1 km COUNT 0", COUNT),
                ("1 km COUNT -1", COUNT),
                ("1 km ANY", ANY),
            ] {
                run(connection, &format!("{search} {rest}"), reply);
            }
            let name = search.split(' ').next().unwrap().to_lowercase();
            let reply = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, &format!("{search} 1"), reply.as_bytes());
        }
        for search in searches("wrong-none") {
            run(connection, &format!("{search} 1 km WITHDIST"), NONE);
            run(connection, &format!("{search} 1 km NEAR"), SYNTAX);
        }
        for search in searches("wrong-text") {
            run(connection, &format!("{search} 1 km"), WRONG_TYPE);
            run(connection, &format!("{search} x km NEAR"), WRONG_TYPE);
        }
        for form in ["GEORADIUSBYMEMBER", "GEORADIUSBYMEMBER_RO"] {
            run(connection, &format!("{form} wrong nobody 1 km"), NO_MEMBER);
            run(connection, &format!("{form} wrong-none nobody x km"), NONE);
        }
    });
    for form in ["GEORADIUS", "GEORADIUS_RO"] {
        check(&[
            (&format!("{form} wrong x 37 1 km"), NOT_A_FLOAT),
            (&format!("{form} wrong-none 15 y 1 km"), NOT_A_FLOAT),
            (
                &format!("{form} wrong 181 37 1 km"),
                b"-ERR invalid longitude,latitude pair 181.000000,37.000000\r\n",
            ),
            (
                &format!("{form} wrong 15 86 1 km"),
                b"-ERR invalid longitude,latitude pair 15.000000,86.000000\r\n",
            ),
        ]);
    }
}

#[test]
fn describes_words_and_keys() {
    on_connection(|connection| {
        for (name, words) in [
            ("georadius", ":-6"),
            ("georadius_ro", ":-6"),
            ("georadiusbymember", ":-5"),
            ("georadiusbymember_ro", ":-5"),
        ] {
            send(connection, &format!("COMMAND INFO {name}"));
            let lines = read_until(connection, "end of information");
            assert_eq!(lines[3..5], [name, words]);
            let flags: usize = lines[5][1..].parse().unwrap();
            assert_eq!(lines[6 + flags..][..3], [":1"; 3], "keys of {name}");
        }
    });
}
