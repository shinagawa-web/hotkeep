use support::{
    Connection, MISSING, OK, array, bulk, check, on_connection, on_connections, request, run,
    then_disconnect,
};

const EMPTY: &[u8] = b"*0\r\n";
const ONE_MISSING: &[u8] = b"*1\r\n*-1\r\n";
const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const UNIT: &[u8] = b"-ERR unsupported unit provided. please use M, KM, FT, MI\r\n";
const GEOADD_COUNT: &[u8] = b"-ERR wrong number of arguments for 'geoadd' command\r\n";
const GEOPOS_COUNT: &[u8] = b"-ERR wrong number of arguments for 'geopos' command\r\n";
const GEODIST_COUNT: &[u8] = b"-ERR wrong number of arguments for 'geodist' command\r\n";
const GEOHASH_COUNT: &[u8] = b"-ERR wrong number of arguments for 'geohash' command\r\n";

type Position = (&'static str, &'static str);

const NEAR_1_1: Position = ("0.99999994039535522", "0.99999945914297683");
const NEAR_2_2: Position = ("2.00000256299972534", "2.0000001856465488");
const NEAR_3_3: Position = ("2.99999982118606567", "3.00000091215010656");

struct Place {
    name: &'static str,
    given: &'static str,
    score: &'static str,
    position: Position,
    hash: &'static str,
}

const PLACES: [Place; 16] = [
    Place {
        name: "zero",
        given: "0 0",
        score: "3377699720527872",
        position: ("0.00000268220901489", "0.00000126736058093"),
        hash: "s0000000000",
    },
    Place {
        name: "east",
        given: "180 0",
        score: "10133099161583616",
        position: ("180", "0.00000126736058093"),
        hash: "80000000000",
    },
    Place {
        name: "west",
        given: "-180 0",
        score: "1125899906842624",
        position: ("-179.99999731779098511", "0.00000126736058093"),
        hash: "80000000000",
    },
    Place {
        name: "almost-east",
        given: "179.999999 0.000001",
        score: "4128299658422954",
        position: ("179.99999731779098511", "0.00000126736058093"),
        hash: "xbpbpbpbpb0",
    },
    Place {
        name: "north",
        given: "0 85.05112878",
        score: "6755399441055744",
        position: ("0.00000268220901489", "85.0511287799999991"),
        hash: "up05b5048p0",
    },
    Place {
        name: "south",
        given: "0 -85.05112878",
        score: "2251799813685248",
        position: ("0.00000268220901489", "-85.05112751263942528"),
        hash: "h0bh0hbj200",
    },
    Place {
        name: "north-east",
        given: "180 85.05112878",
        score: "13510798882111488",
        position: ("180", "85.0511287799999991"),
        hash: "bp05b5048p0",
    },
    Place {
        name: "south-west",
        given: "-180 -85.05112878",
        score: "0",
        position: ("-179.99999731779098511", "-85.05112751263942528"),
        hash: "00bh0hbj200",
    },
    Place {
        name: "below-zero",
        given: "-0.000001 -0.000001",
        score: "1125899906842623",
        position: ("-0.00000268220901489", "-0.00000126736058093"),
        hash: "7zzzzzzzzz0",
    },
    Place {
        name: "Palermo",
        given: "13.361389 38.115556",
        score: "3479099956230698",
        position: ("13.36138933897018433", "38.11555639549629859"),
        hash: "sqc8b49rny0",
    },
    Place {
        name: "Catania",
        given: "15.087269 37.502669",
        score: "3479447370796909",
        position: ("15.08726745843887329", "37.50266842333162032"),
        hash: "sqdtr74hyu0",
    },
    Place {
        name: "Tokyo",
        given: "139.6917 35.6895",
        score: "4171231230197045",
        position: ("139.69170123338699341", "35.68950126697937009"),
        hash: "xn774c06kt0",
    },
    Place {
        name: "New-York",
        given: "-74.006 40.7128",
        score: "1791873974549446",
        position: ("-74.0060010552406311", "40.71279898695150479"),
        hash: "dr5regw3pp0",
    },
    Place {
        name: "Sydney",
        given: "151.2093 -33.8688",
        score: "3252046221964352",
        position: ("151.20929986238479614", "-33.86880091934155956"),
        hash: "r3gx2f77bj0",
    },
    Place {
        name: "London",
        given: "-0.1278 51.5074",
        score: "2163557714755072",
        position: ("-0.12779921293258667", "51.50740077990133159"),
        hash: "gcpvj0duq50",
    },
    Place {
        name: "Rio",
        given: "-43.1729 -22.9068",
        score: "1008484280450656",
        position: ("-43.17289799451828003", "-22.90680107158666345"),
        hash: "75cm9tfqnw0",
    },
];

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn positions(positions: &[Option<Position>]) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", positions.len()).into_bytes();
    for position in positions {
        reply.extend(match position {
            Some((longitude, latitude)) => array(&[longitude, latitude]),
            None => b"*-1\r\n".to_vec(),
        });
    }
    reply
}

fn invalid(longitude: &str, latitude: &str) -> Vec<u8> {
    format!("-ERR invalid longitude,latitude pair {longitude},{latitude}\r\n").into_bytes()
}

fn add_places(connection: &mut Connection, key: &str) -> String {
    let mut line = format!("GEOADD {key}");
    let mut names = String::new();
    for place in &PLACES {
        line += &format!(" {} {}", place.given, place.name);
        names += &format!(" {}", place.name);
    }
    run(connection, &line, &number(PLACES.len()));
    names
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

#[test]
fn scores_over_the_whole_world() {
    on_connection(|connection| {
        add_places(connection, "geo-scores");
        for place in &PLACES {
            let line = format!("ZSCORE geo-scores {}", place.name);
            run(connection, &line, &bulk(place.score.as_bytes()));
        }
    });
}

#[test]
fn positions_over_the_whole_world() {
    on_connection(|connection| {
        let names = add_places(connection, "geo-positions");
        let all: Vec<_> = PLACES.iter().map(|place| Some(place.position)).collect();
        let line = format!("GEOPOS geo-positions{names}");
        run(connection, &line, &positions(&all));
    });
}

#[test]
fn hashes_over_the_whole_world() {
    on_connection(|connection| {
        let names = add_places(connection, "geo-hashes");
        let all: Vec<_> = PLACES.iter().map(|place| place.hash).collect();
        let line = format!("GEOHASH geo-hashes{names}");
        run(connection, &line, &array(&all));
    });
}

#[test]
fn distances_in_every_unit() {
    on_connection(|connection| {
        add_places(connection, "geo-units");
        for (words, distance) in [
            ("Palermo Catania", "166274.1516"),
            ("Catania Palermo", "166274.1516"),
            ("Palermo Catania m", "166274.1516"),
            ("Palermo Catania km", "166.2742"),
            ("Palermo Catania KM", "166.2742"),
            ("Palermo Catania mi", "103.3182"),
            ("Palermo Catania Ft", "545518.8700"),
            ("Palermo Palermo", "0.0000"),
            ("Palermo Palermo km", "0.0000"),
            ("zero below-zero", "0.6599"),
            ("zero below-zero km", "0.0007"),
            ("east west", "0.2983"),
            ("east almost-east ft", "0.9788"),
            ("zero east", "20020733.6202"),
            ("north south km", "18919.8446"),
            ("Tokyo New-York km", "10851.8688"),
            ("Sydney London mi", "10562.5463"),
        ] {
            let line = format!("GEODIST geo-units {words}");
            run(connection, &line, &bulk(distance.as_bytes()));
        }
    });
}

#[test]
fn missing_members_and_keys() {
    check(&[
        ("GEOADD geo-part 1 1 a", b":1\r\n"),
        ("GEOPOS geo-part", EMPTY),
        ("GEOPOS geo-part b", ONE_MISSING),
        (
            "GEOPOS geo-part b a b",
            &positions(&[None, Some(NEAR_1_1), None]),
        ),
        ("GEOHASH geo-part", EMPTY),
        (
            "GEOHASH geo-part b a",
            b"*2\r\n$-1\r\n$11\r\ns00twy01mt0\r\n",
        ),
        ("GEODIST geo-part a b", MISSING),
        ("GEODIST geo-part b a km", MISSING),
        ("GEODIST geo-part b b", MISSING),
        ("GEOPOS geo-none", EMPTY),
        ("GEOPOS geo-none a b", b"*2\r\n*-1\r\n*-1\r\n"),
        ("GEOHASH geo-none", EMPTY),
        ("GEOHASH geo-none a b", b"*2\r\n$-1\r\n$-1\r\n"),
        ("GEODIST geo-none a a", MISSING),
        ("EXISTS geo-none", b":0\r\n"),
    ]);
}

#[test]
fn replies_in_resp3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("GEOADD geo-resp3 1 1 a 180 0 b", b":2\r\n".as_slice()),
            (
                "GEOPOS geo-resp3 a c b",
                b"*3\r\n*2\r\n,0.99999994039535522\r\n,0.99999945914297683\r\n_\r\n\
                *2\r\n,180\r\n,0.00000126736058093\r\n",
            ),
            ("GEOPOS geo-resp3-none a", b"*1\r\n_\r\n"),
            ("GEOPOS geo-resp3-none", EMPTY),
            ("ZSCORE geo-resp3 b", b",10133099161583616\r\n"),
            ("GEODIST geo-resp3 a a", b"$6\r\n0.0000\r\n"),
            ("GEODIST geo-resp3 a c", RESP3_MISSING),
            ("GEODIST geo-resp3-none a c", RESP3_MISSING),
            (
                "GEOHASH geo-resp3 a c",
                b"*2\r\n$11\r\ns00twy01mt0\r\n_\r\n",
            ),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn a_place_that_moves() {
    check(&[
        ("GEOADD geo-move 1 1 a 2 2 b", b":2\r\n"),
        ("GEOADD geo-move 1 1 a", b":0\r\n"),
        ("GEOADD geo-move 3 3 a", b":0\r\n"),
        (
            "GEOPOS geo-move a b",
            &positions(&[Some(NEAR_3_3), Some(NEAR_2_2)]),
        ),
        ("GEOADD geo-move CH 3 3 a", b":0\r\n"),
        ("GEOADD geo-move ch 1 1 a 2 2 b 3 3 c", b":2\r\n"),
        ("ZCARD geo-move", b":3\r\n"),
        ("GEOADD geo-move 1 1 d 2 2 d", b":1\r\n"),
        ("GEOADD geo-move CH 1 1 e 2 2 e", b":2\r\n"),
        (
            "GEOPOS geo-move d e",
            &positions(&[Some(NEAR_2_2), Some(NEAR_2_2)]),
        ),
    ]);
}

#[test]
fn only_new_or_only_present_places() {
    check(&[
        ("GEOADD geo-only XX 1 1 a", b":0\r\n"),
        ("EXISTS geo-only", b":0\r\n"),
        ("GEOADD geo-only NX 1 1 a", b":1\r\n"),
        ("GEOADD geo-only nx CH 2 2 a 2 2 b", b":1\r\n"),
        ("GEOADD geo-only XX 3 3 b 3 3 c", b":0\r\n"),
        (
            "GEOPOS geo-only a b c",
            &positions(&[Some(NEAR_1_1), Some(NEAR_3_3), None]),
        ),
        ("GEOADD geo-only CH xx 3 3 a 3 3 b 3 3 c", b":1\r\n"),
        ("GEOADD geo-only NX NX CH CH 1 1 c", b":1\r\n"),
        ("GEOADD geo-only 2 2 NX", b":1\r\n"),
        (
            "GEOPOS geo-only a c NX",
            &positions(&[Some(NEAR_3_3), Some(NEAR_1_1), Some(NEAR_2_2)]),
        ),
    ]);
}

#[test]
fn together_with_sorted_set_commands() {
    check(&[
        (
            "GEOADD geo-set 15.087269 37.502669 Catania 13.361389 38.115556 Palermo",
            b":2\r\n",
        ),
        ("TYPE geo-set", b"+zset\r\n"),
        (
            "ZADD geo-set 0 low 3479099956230698 same 1.5 half 1 one",
            b":4\r\n",
        ),
        (
            "ZRANGE geo-set 0 -1",
            &array(&["low", "one", "half", "Palermo", "same", "Catania"]),
        ),
        (
            "GEOPOS geo-set same low",
            &positions(&[
                Some(("13.36138933897018433", "38.11555639549629859")),
                Some(("-179.99999731779098511", "-85.05112751263942528")),
            ]),
        ),
        (
            "GEOHASH geo-set one half",
            &array(&["00bh0hbj210", "00bh0hbj210"]),
        ),
        ("GEODIST geo-set same Palermo", b"$6\r\n0.0000\r\n"),
        ("ZREM geo-set Palermo low one half", b":4\r\n"),
        ("GEOPOS geo-set Palermo", ONE_MISSING),
        ("GEODIST geo-set same Catania", b"$11\r\n166274.1516\r\n"),
        ("ZREM geo-set same Catania", b":2\r\n"),
        ("EXISTS geo-set", b":0\r\n"),
    ]);
}

#[test]
fn spellings_of_numbers() {
    check(&[
        ("GEOADD geo-spell +1 .5 a 1. -0 b 0x10 1e1 c", b":3\r\n"),
        (
            "GEOPOS geo-spell a b c",
            &positions(&[
                Some(("0.99999994039535522", "0.50000036325177888")),
                Some(("0.99999994039535522", "0.00000126736058093")),
                Some(("16.00000172853469849", "10.00000092823272979")),
            ]),
        ),
    ]);
}

#[test]
fn places_out_of_range() {
    on_connection(|connection| {
        for (place, longitude, latitude) in [
            ("180.0001 0", "180.000100", "0.000000"),
            ("-180.0001 0", "-180.000100", "0.000000"),
            ("0 85.05112879", "0.000000", "85.051129"),
            ("0 -85.0512", "0.000000", "-85.051200"),
            ("0 90", "0.000000", "90.000000"),
            ("inf 0", "inf", "0.000000"),
            ("0 -inf", "0.000000", "-inf"),
        ] {
            let error = invalid(longitude, latitude);
            run(connection, &format!("GEOADD geo-range {place} a"), &error);
            let line = format!("GEOADD geo-range 1 1 good {place} bad 2 2 b");
            run(connection, &line, &error);
        }
        run(connection, "EXISTS geo-range", b":0\r\n");
        run(connection, "GEOADD geo-range 1 1 a", b":1\r\n");
        let error = invalid("200.000000", "0.000000");
        run(connection, "GEOADD geo-range 2 2 a 200 0 b", &error);
        run(connection, "GEOADD geo-range NX 200 0 a", &error);
        run(connection, "GEOADD geo-range XX 200 0 b", &error);
        let left = positions(&[Some(NEAR_1_1), None]);
        run(connection, "GEOPOS geo-range a b", &left);
    });
}

#[test]
fn places_that_are_no_numbers() {
    on_connection(|connection| {
        for text in ["", "abc", "1x", "nan", "1e309", "1,5"] {
            for place in [format!("{text} 0"), format!("0 {text}")] {
                let line = format!("GEOADD geo-text 1 1 good {place} bad");
                run(connection, &line, NOT_A_FLOAT);
            }
        }
        run(connection, "EXISTS geo-text", b":0\r\n");
    });
}

#[test]
fn refused_options_units_and_numbers_of_words() {
    check(&[
        ("GEOADD", GEOADD_COUNT),
        ("GEOADD geo-words 1 1", GEOADD_COUNT),
        ("GEOADD geo-words CH NX", GEOADD_COUNT),
        ("GEOADD geo-words NX 1 1", SYNTAX),
        ("GEOADD geo-words 1 1 a 2", SYNTAX),
        ("GEOADD geo-words 1 1 a 2 2", SYNTAX),
        ("GEOADD geo-words 1 1 a NX", SYNTAX),
        ("GEOADD geo-words NX XX 1 1 a", SYNTAX),
        ("GEOADD geo-words GT 1 1 a", SYNTAX),
        ("GEOADD geo-words INCR 1 1 a", SYNTAX),
        ("EXISTS geo-words", b":0\r\n"),
        ("GEOPOS", GEOPOS_COUNT),
        ("GEOHASH", GEOHASH_COUNT),
        ("GEODIST geo-words a", GEODIST_COUNT),
        ("GEODIST geo-words a b parsec", UNIT),
        ("GEODIST geo-words a b ", UNIT),
        ("GEODIST geo-words a b km km", SYNTAX),
    ]);
}

#[test]
fn wrong_type_and_which_error_comes_first() {
    check(&[
        ("SET geo-text-key v", OK),
        ("GEOADD geo-text-key 1 1 a", WRONG_TYPE),
        ("GEOADD geo-text-key XX 1 1 a", WRONG_TYPE),
        ("GEOPOS geo-text-key", WRONG_TYPE),
        ("GEOPOS geo-text-key a", WRONG_TYPE),
        ("GEOHASH geo-text-key", WRONG_TYPE),
        ("GEOHASH geo-text-key a", WRONG_TYPE),
        ("GEODIST geo-text-key a b", WRONG_TYPE),
        (
            "GEOADD geo-text-key 200 1 a",
            &invalid("200.000000", "1.000000"),
        ),
        ("GEOADD geo-text-key 1 x a", NOT_A_FLOAT),
        ("GEOADD geo-text-key 1 1 a 2", SYNTAX),
        ("GEODIST geo-text-key a b parsec", UNIT),
        ("GEODIST geo-text-key a b parsec km", SYNTAX),
        ("GEOADD geo-first 200 x a", NOT_A_FLOAT),
        (
            "GEOADD geo-first 200 0 a x 0 b",
            &invalid("200.000000", "0.000000"),
        ),
        ("GEOADD geo-first x 0 a 200 0 b", NOT_A_FLOAT),
        ("GEOADD geo-first NX XX 200 0 a", SYNTAX),
        ("GET geo-text-key", b"$1\r\nv\r\n"),
    ]);
}

#[test]
fn inside_a_transaction() {
    let replies = [
        b"*5\r\n:2\r\n".to_vec(),
        positions(&[Some(NEAR_1_1), None]),
        bulk(b"157.2701"),
        b"*2\r\n$11\r\ns00twy01mt0\r\n$-1\r\n".to_vec(),
        invalid("200.000000", "1.000000"),
    ];
    check(&[
        ("MULTI", OK),
        ("GEOADD geo-multi 1 1 a 2 2 b", QUEUED),
        ("GEOPOS geo-multi a c", QUEUED),
        ("GEODIST geo-multi a b km", QUEUED),
        ("GEOHASH geo-multi a c", QUEUED),
        ("GEOADD geo-multi 200 1 c", QUEUED),
        ("EXEC", &replies.concat()),
        ("MULTI", OK),
        ("GEOADD geo-multi 3 3 c", QUEUED),
        ("GEOADD geo-multi 1 1", GEOADD_COUNT),
        ("EXEC", ABORTED),
        ("ZCARD geo-multi", b":2\r\n"),
    ]);
}

#[test]
fn watched_places() {
    let refused = invalid("200.000000", "0.000000");
    let unchanged = b"*1\r\n+PONG\r\n".as_slice();
    let changed = b"*-1\r\n".as_slice();
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "GEOADD geo-watch 1 1 a", b":1\r\n");
        for (line, reply, end) in [
            ("GEOADD geo-watch 1 1 a", b":0\r\n".as_slice(), unchanged),
            ("GEOADD geo-watch NX 2 2 a", b":0\r\n", unchanged),
            ("GEOADD geo-watch XX 2 2 b", b":0\r\n", unchanged),
            ("GEOADD geo-watch 2 2 b 200 0 c", &refused, unchanged),
            ("GEOHASH geo-watch b", b"*1\r\n$-1\r\n", unchanged),
            ("GEOPOS geo-watch b", ONE_MISSING, unchanged),
            ("GEODIST geo-watch a a", b"$6\r\n0.0000\r\n", unchanged),
            ("GEOADD geo-watch 2 2 a", b":0\r\n", changed),
            ("GEOADD geo-watch 2 2 b", b":1\r\n", changed),
        ] {
            run(first, "WATCH geo-watch", OK);
            run(second, line, reply);
            run(first, "MULTI", OK);
            run(first, "PING", QUEUED);
            run(first, "EXEC", end);
        }
    });
}

#[test]
fn command_information() {
    for (name, words) in [
        ("geoadd", -5),
        ("geopos", -2),
        ("geodist", -4),
        ("geohash", -2),
    ] {
        then_disconnect(|connection| {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            assert_eq!(read_line(connection), "*1");
            assert!(read_line(connection).starts_with('*'));
            connection.expect_reply(&bulk(name.as_bytes()));
            assert_eq!(read_line(connection), format!(":{words}"), "{name}");
            let flags = read_line(connection)[1..].parse().unwrap();
            for _ in 0..flags {
                read_line(connection);
            }
            connection.expect_reply(b":1\r\n:1\r\n:1\r\n");
        });
    }
}
