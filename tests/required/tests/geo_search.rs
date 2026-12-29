use support::{Connection, OK, on_connection, on_connections, request, run};

const PLACES: [&str; 4] = [
    "13.361389 38.115556 Palermo",
    "15.087269 37.502669 Catania",
    "12.758489 38.788135 west",
    "17.241510 38.788135 east",
];
const PALERMO: [&str; 3] = [
    "190.4424",
    ":3479099956230698",
    "(13.36138933897018433 38.11555639549629859)",
];
const CATANIA: [&str; 3] = [
    "56.4413",
    ":3479447370796909",
    "(15.08726745843887329 37.50266842333162032)",
];
const MANY: usize = 2000;
const EARTH_RADIUS: f64 = 6372797.560856;
const SYNTAX: &str = "-ERR syntax error";
const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value";
const UNIT: &str = "-ERR unsupported unit provided. please use M, KM, FT, MI";
const NOT_A_FLOAT: &str = "-ERR value is not a valid float";
const FEW_CORNERS: &str = "-ERR GEOSEARCH BYPOLYGON must have at least 3 vertices";
const FEW_WORDS: &str = "-ERR wrong number of arguments for 'geosearch' command";
const FEW_STORE_WORDS: &str = "-ERR wrong number of arguments for 'geosearchstore' command";
const STORE_EXTRAS: &str =
    "-ERR GEOSEARCHSTORE is not compatible with WITHDIST, WITHHASH and WITHCOORD options";

enum Reply {
    One(String),
    List(Vec<Reply>),
}

impl Reply {
    fn text(&self) -> String {
        match self {
            Reply::One(text) => text.clone(),
            Reply::List(_) => format!("({})", self.items().join(" ")),
        }
    }

    fn items(&self) -> Vec<String> {
        match self {
            Reply::One(text) => panic!("expected a list, received {text}"),
            Reply::List(replies) => replies.iter().map(Reply::text).collect(),
        }
    }
}

fn read_reply(connection: &mut Connection) -> Reply {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap().trim_end().to_string();
    let mut list = |count: usize| {
        let replies = (0..count).map(|_| read_reply(connection));
        Reply::List(replies.collect())
    };
    match line.split_at(1) {
        ("*", "-1") => Reply::One("nothing".into()),
        ("*" | "~", count) => list(count.parse().unwrap()),
        ("%", count) => list(2 * count.parse::<usize>().unwrap()),
        ("$", length) => {
            let mut text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
            text.truncate(text.len() - 2);
            Reply::One(String::from_utf8(text).unwrap())
        }
        _ => Reply::One(line),
    }
}

fn ask(connection: &mut Connection, line: &str) -> Reply {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_reply(connection)
}

fn expect(connection: &mut Connection, line: &str, reply: &str) {
    assert_eq!(ask(connection, line).text(), reply, "{line}");
}

fn expect_each(connection: &mut Connection, start: &str, cases: &[(&str, &str)]) {
    for (rest, reply) in cases {
        expect(connection, &format!("{start} {rest}"), reply);
    }
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items
}

fn expect_any_order(connection: &mut Connection, line: &str, members: &str) {
    let expected = members.split_whitespace().map(String::from).collect();
    let received = ask(connection, line).items();
    assert_eq!(sorted(received), sorted(expected), "{line}");
}

fn add(connection: &mut Connection, key: &str, places: &[&str]) {
    let line = format!("GEOADD {key} {}", places.join(" "));
    expect(connection, &line, &format!(":{}", places.len()));
}

fn add_many(connection: &mut Connection, key: &str) -> Vec<(String, f64, f64)> {
    let mut state = 12345_u64;
    let mut next = |range: f64| {
        state = state * 1103515245 % 2147483647;
        state as f64 / 2147483647.0 * range
    };
    let places: Vec<_> = (0..MANY)
        .map(|_| format!("{:.6} {:.6}", next(60.0) - 20.0, next(50.0) + 5.0))
        .collect();
    let line: String = (0..MANY)
        .map(|number| format!(" {} p{number}", places[number]))
        .collect();
    expect(connection, &format!("GEOADD {key}{line}"), ":2000");
    let names: String = (0..MANY).map(|number| format!(" p{number}")).collect();
    let positions = ask(connection, &format!("GEOPOS {key}{names}")).items();
    let position = |(number, text): (usize, &String)| {
        let (longitude, latitude) = text[1..text.len() - 1].split_once(' ').unwrap();
        let [longitude, latitude] = [longitude, latitude].map(|word| word.parse().unwrap());
        (format!("p{number}"), longitude, latitude)
    };
    positions.iter().enumerate().map(position).collect()
}

fn names_where(places: &[(String, f64, f64)], is_inside: impl Fn(f64, f64) -> bool) -> Vec<String> {
    let inside = places
        .iter()
        .filter(|(_, longitude, latitude)| is_inside(*longitude, *latitude));
    sorted(inside.map(|(name, _, _)| name.clone()).collect())
}

fn width_between(first: f64, second: f64, latitude: f64) -> f64 {
    let half = ((first - second).to_radians() / 2.0).sin();
    2.0 * EARTH_RADIUS * (latitude.to_radians().cos() * half.abs()).asin()
}

fn is_in_polygon(corners: &[(f64, f64)], longitude: f64, latitude: f64) -> bool {
    let next = corners.iter().cycle().skip(1);
    let crossed = corners.iter().zip(next).filter(|(a, b)| {
        (a.1 > latitude) != (b.1 > latitude)
            && longitude < (b.0 - a.0) * (latitude - a.1) / (b.1 - a.1) + a.0
    });
    crossed.count() % 2 == 1
}

#[test]
fn from_member_and_from_position() {
    on_connection(|connection| {
        add(connection, "from", &PLACES);
        expect_each(
            connection,
            "GEOSEARCH from",
            &[
                (
                    "FROMMEMBER Palermo BYRADIUS 200 km ASC",
                    "(Palermo west Catania)",
                ),
                ("FROMLONLAT 15 37 BYRADIUS 200 km ASC", "(Catania Palermo)"),
                ("FROMLONLAT 15 37 BYRADIUS 20 km", "()"),
                ("FROMMEMBER Palermo BYRADIUS 0 km", "(Palermo)"),
                (
                    "ASC BYRADIUS 200 km FROMMEMBER Palermo",
                    "(Palermo west Catania)",
                ),
                (
                    "frommember Palermo byradius 100 Km withdist desc",
                    "((west 91.4007) (Palermo 0.0000))",
                ),
                (
                    "bybox 400 400 kM asc fromlonlat 1.5e1 37.0",
                    "(Catania Palermo east west)",
                ),
            ],
        );
        let line = "GEOSEARCH from FROMMEMBER Palermo BYRADIUS 200 km";
        expect_any_order(connection, line, "west Catania Palermo");
    });
}

#[test]
fn each_unit() {
    on_connection(|connection| {
        add(connection, "units", &PLACES);
        for (radius, side, unit, west, catania) in [
            ("170000", "340000", "m", "91400.6586", "166274.1516"),
            ("170", "340", "km", "91.4007", "166.2742"),
            ("105.5", "211", "mi", "56.7939", "103.3182"),
            ("557000", "1114000", "ft", "299870.9272", "545518.8700"),
        ] {
            let reply = format!("((Palermo 0.0000) (west {west}) (Catania {catania}))");
            for unit in [unit.to_string(), unit.to_uppercase()] {
                for shape in [format!("BYRADIUS {radius}"), format!("BYBOX {side} {side}")] {
                    let line =
                        format!("GEOSEARCH units FROMMEMBER Palermo {shape} {unit} ASC WITHDIST");
                    expect(connection, &line, &reply);
                }
            }
        }
    });
}

#[test]
fn order_and_count() {
    on_connection(|connection| {
        add(connection, "order", &PLACES);
        expect_each(
            connection,
            "GEOSEARCH order FROMLONLAT 15 37 BYBOX 400 400 km",
            &[
                ("ASC", "(Catania Palermo east west)"),
                ("DESC", "(west east Palermo Catania)"),
                ("ASC DESC", "(west east Palermo Catania)"),
                ("DESC ASC", "(Catania Palermo east west)"),
                ("ASC COUNT 3", "(Catania Palermo east)"),
                ("COUNT 3 DESC", "(west east Palermo)"),
                ("DESC COUNT 1", "(west)"),
                ("ASC COUNT 100", "(Catania Palermo east west)"),
                ("ASC COUNT 3 COUNT 1", "(Catania)"),
                ("COUNT 1", "(Catania)"),
            ],
        );
        let line = "GEOSEARCH order FROMLONLAT 15 37 BYBOX 400 400 km COUNT 2";
        expect_any_order(connection, line, "Palermo Catania");
    });
}

#[test]
fn count_with_any() {
    on_connection(|connection| {
        add(connection, "any", &PLACES);
        let start = "GEOSEARCH any FROMLONLAT 15 37 BYBOX 400 400 km";
        let near = ["Catania", "Palermo", "east", "west"];
        for count in 1..=5 {
            for (options, from_near) in [
                (format!("COUNT {count} ANY"), None),
                (format!("ANY COUNT {count}"), None),
                (format!("COUNT {count} ANY ASC"), Some(true)),
                (format!("DESC COUNT {count} ANY"), Some(false)),
            ] {
                let line = format!("{start} {options}");
                let received = ask(connection, &line).items();
                let places = received.iter().map(|name| {
                    let place = near.iter().position(|near| near == name);
                    place.unwrap_or_else(|| panic!("{line} finds {name}"))
                });
                let places: Vec<_> = places.collect();
                let mut in_order = places.clone();
                in_order.sort();
                in_order.dedup();
                assert_eq!(in_order.len(), count.min(4), "{line}");
                match from_near {
                    Some(true) => assert_eq!(places, in_order, "{line}"),
                    Some(false) => assert!(places.iter().rev().eq(&in_order), "{line}"),
                    None => {}
                }
            }
        }
        let error = "-ERR the ANY argument requires COUNT argument";
        expect(connection, &format!("{start} ANY"), error);
    });
}

#[test]
fn extras_alone_and_together() {
    on_connection(|connection| {
        add(connection, "extras", &PLACES);
        let start = "GEOSEARCH extras FROMLONLAT 15 37 BYRADIUS 200 km ASC";
        for version in [2, 3] {
            if version == 3 {
                ask(connection, "HELLO 3");
            }
            for chosen in 1..8 {
                let options: Vec<_> = ["WITHDIST", "WITHHASH", "WITHCOORD"]
                    .into_iter()
                    .enumerate()
                    .filter(|(place, _)| chosen & (1 << place) != 0)
                    .collect();
                let found = [("Catania", CATANIA), ("Palermo", PALERMO)].map(|(name, extras)| {
                    let extras: String = options
                        .iter()
                        .map(|(place, _)| format!(" {}", extras[*place]))
                        .collect();
                    format!("({name}{extras})")
                });
                let mut reply = format!("({})", found.join(" "));
                if version == 3 {
                    for number in ["15.08", "37.50", "13.36", "38.11"] {
                        reply = reply.replace(number, &format!(",{number}"));
                    }
                }
                let mut words: Vec<_> = options.iter().map(|(_, word)| *word).collect();
                expect(connection, &format!("{start} {}", words.join(" ")), &reply);
                words.reverse();
                expect(connection, &format!("{start} {}", words.join(" ")), &reply);
            }
            expect(connection, start, "(Catania Palermo)");
            let missing = "GEOSEARCH extras-none FROMLONLAT 15 37 BYRADIUS 9 km WITHCOORD";
            expect(connection, missing, "()");
        }
    });
}

#[test]
fn box_sides() {
    on_connection(|connection| {
        add(
            connection,
            "box",
            &["0 0 middle", "1 0 right", "0 1 top", "1 1 corner"],
        );
        expect_each(
            connection,
            "GEOSEARCH box FROMMEMBER middle",
            &[
                ("BYBOX 200 200 km ASC", "(middle)"),
                ("BYBOX 230 200 km ASC", "(middle right)"),
                ("BYBOX 200 230 km ASC", "(middle top)"),
                (
                    "BYBOX 230 230 km ASC WITHDIST",
                    "((middle 0.0000) (right 111.2260) (top 111.2261) (corner 157.2934))",
                ),
                ("BYRADIUS 115 km ASC", "(middle right top)"),
                ("BYBOX 0 0 km ASC", "(middle)"),
            ],
        );
    });
}

#[test]
fn polygons() {
    on_connection(|connection| {
        add(connection, "polygon", &PLACES);
        expect_each(
            connection,
            "GEOSEARCH polygon BYPOLYGON",
            &[
                (
                    "4 12 37 16 37 16 39 12 39 ASC WITHDIST",
                    "((Palermo 56987.4933) (Catania 111411.0839) (west 138085.5878))",
                ),
                ("4 12 39 16 39 16 37 12 37 DESC COUNT 2", "(west Catania)"),
                (
                    "4 12 37 16 37 16 39 12 39 COUNT 1 ASC WITHCOORD WITHHASH WITHDIST",
                    "((Palermo 56987.4933 :3479099956230698 (13.36138933897018433 38.11555639549629859)))",
                ),
                ("3 12.8 38.8 15.2 37.4 13 37 ASC", "(Palermo)"),
                ("5 12 37 18 37 18 39 15 37.2 12 39 ASC", "(Palermo)"),
                ("3 12 37 14 37 16 37", "()"),
                ("3 50 50 51 50 50 51", "()"),
            ],
        );
        let line = "GEOSEARCH polygon BYPOLYGON 4 12 37 16 37 16 39 12 39";
        expect_any_order(connection, line, "west Catania Palermo");
    });
}

#[test]
fn over_the_date_line() {
    on_connection(|connection| {
        add(
            connection,
            "date-line",
            &[
                "179.9 0 west",
                "-179.9 0 east",
                "179.5 0.3 far-west",
                "-179 -0.5 far-east",
                "0 0 zero",
            ],
        );
        let all = "((east 0.0000) (west 22.2454) (far-west 74.6125) (far-east 114.5134))";
        expect_each(
            connection,
            "GEOSEARCH date-line ASC WITHDIST",
            &[
                (
                    "FROMLONLAT -180 0 BYRADIUS 100 km",
                    "((west 11.1227) (east 11.1227) (far-west 64.8552))",
                ),
                (
                    "FROMMEMBER west BYRADIUS 30 km",
                    "((west 0.0000) (east 22.2454))",
                ),
                (
                    "FROMMEMBER west BYBOX 60 60 km",
                    "((west 0.0000) (east 22.2454))",
                ),
                ("FROMMEMBER east BYRADIUS 200 km", all),
                ("FROMMEMBER east BYBOX 300 200 km", all),
                (
                    "BYPOLYGON 4 179 -1 180 -1 180 1 179 1",
                    "((far-west 33367.9706) (west 44490.4312))",
                ),
            ],
        );
    });
}

#[test]
fn near_a_pole() {
    on_connection(|connection| {
        add(
            connection,
            "pole",
            &[
                "0 85 top",
                "90 85 right",
                "-90 85 left",
                "0 84 lower",
                "0 80 low",
                "0 -85 south",
            ],
        );
        expect_each(
            connection,
            "GEOSEARCH pole ASC WITHDIST",
            &[
                (
                    "FROMLONLAT 0 85.05 BYRADIUS 700 km",
                    "((top 5.5614) (lower 116.7877) (low 561.6927))",
                ),
                (
                    "FROMMEMBER top BYBOX 1000 300 km",
                    "((top 0.0000) (lower 111.2264))",
                ),
                ("FROMLONLAT 0 -85 BYRADIUS 100 km", "((south 0.0000))"),
                (
                    "BYPOLYGON 4 -10 83 10 83 10 85.05 -10 85.05",
                    "((lower 12805.7989) (top 98420.5819))",
                ),
            ],
        );
        let line = "GEOSEARCH pole FROMLONLAT 0 85.05 BYRADIUS 1200 km";
        expect_any_order(connection, line, "top lower low left right");
    });
}

#[test]
fn very_large_and_very_small() {
    on_connection(|connection| {
        add(
            connection,
            "large",
            &["0 0 middle", "95 0 right", "179 0 back", "0 80 top"],
        );
        let all = "((middle 0.0003) (top 8898.1041) (right 10566.4985) (back 19909.5077))";
        expect_each(
            connection,
            "GEOSEARCH large FROMLONLAT 0 0 ASC WITHDIST",
            &[
                ("BYRADIUS 20000 km", all),
                ("BYRADIUS 1e300 km", all),
                ("BYRADIUS inf km", all),
                ("BYBOX 50000 50000 km", all),
                ("BYRADIUS 9000 km", "((middle 0.0003) (top 8898.1041))"),
                ("BYBOX 100 18000 km", "((middle 0.0003) (top 8898.1041))"),
            ],
        );
        add(
            connection,
            "small",
            &["10 10 middle", "10.00001 10 right", "10 10.00002 top"],
        );
        expect_each(
            connection,
            "GEOSEARCH small FROMMEMBER middle ASC WITHDIST",
            &[
                ("BYRADIUS 0.5 m", "((middle 0.0000))"),
                ("BYRADIUS 0.0015 km", "((middle 0.0000) (right 0.0006))"),
                (
                    "BYRADIUS 3 m",
                    "((middle 0.0000) (right 0.5876) (top 2.2554))",
                ),
                ("BYBOX 3 1 m", "((middle 0.0000) (right 0.5876))"),
                ("BYBOX 1 5 m", "((middle 0.0000) (top 2.2554))"),
            ],
        );
    });
}

#[test]
fn missing_key_and_member() {
    on_connection(|connection| {
        add(connection, "present", &PLACES);
        expect_each(
            connection,
            "GEOSEARCH",
            &[
                ("absent FROMMEMBER nobody BYRADIUS 1 km", "()"),
                ("absent FROMLONLAT 0 0 BYBOX 1 1 km WITHDIST ASC", "()"),
                ("absent BYPOLYGON 3 1 1 2 1 2 2", "()"),
                ("absent FROMMEMBER nobody BYRADIUS 1 yd", UNIT),
                (
                    "present FROMMEMBER nobody BYRADIUS 1 km",
                    "-ERR member nobody does not exist",
                ),
                (
                    "present FROMMEMBER palermo BYBOX 1 1 km",
                    "-ERR member palermo does not exist",
                ),
            ],
        );
        expect(connection, "EXISTS absent", ":0");
    });
}

#[test]
fn many_places_in_a_circle() {
    on_connection(|connection| {
        let places = add_many(connection, "circle");
        for center in ["p7", "p400", "p1999"] {
            let mut requests = Vec::new();
            for (name, _, _) in &places {
                let words = ["GEODIST", "circle", center, name, "km"].map(str::as_bytes);
                requests.extend(request(&words));
            }
            connection.send(&requests);
            let mut distances: Vec<_> = places
                .iter()
                .map(|(name, _, _)| (read_reply(connection).text(), name))
                .collect();
            distances.sort_by(|a, b| {
                let [a, b] = [a, b].map(|(distance, _)| distance.parse::<f64>().unwrap());
                a.total_cmp(&b)
            });
            for radius in [50.0, 700.0, 3000.0] {
                let inside = distances
                    .iter()
                    .take_while(|(distance, _)| distance.parse::<f64>().unwrap() < radius);
                let mut expected: Vec<_> = inside
                    .map(|(distance, name)| format!("({name} {distance})"))
                    .collect();
                let line =
                    format!("GEOSEARCH circle FROMMEMBER {center} BYRADIUS {radius} km WITHDIST");
                let ascending = ask(connection, &format!("{line} ASC")).items();
                assert_eq!(ascending, expected, "{line}");
                let nearest = ask(connection, &format!("{line} ASC COUNT 20")).items();
                assert_eq!(nearest, expected[..expected.len().min(20)], "{line}");
                let any = ask(connection, &format!("{line} COUNT 20 ANY")).items();
                assert_eq!(any.len(), expected.len().min(20), "{line}");
                assert!(any.iter().all(|found| expected.contains(found)), "{line}");
                expected.reverse();
                let descending = ask(connection, &format!("{line} DESC")).items();
                assert_eq!(descending, expected, "{line}");
            }
        }
    });
}

#[test]
fn many_places_in_boxes_and_polygons() {
    on_connection(|connection| {
        let places = add_many(connection, "areas");
        for (longitude, latitude, width, height) in [
            (10.0, 30.0, 500.0, 500.0),
            (0.0, 45.0, 3000.0, 400.0),
            (35.0, 10.0, 300.0, 4000.0),
            (12.0, 33.0, 6000.0, 5000.0),
        ] {
            let line = format!(
                "GEOSEARCH areas FROMLONLAT {longitude} {latitude} BYBOX {width} {height} km"
            );
            let expected = names_where(&places, |east, north| {
                width_between(east, longitude, north) < width * 500.0
                    && (north - latitude).to_radians().abs() * EARTH_RADIUS < height * 500.0
            });
            assert!(expected.len() > 10, "{line}");
            assert_eq!(sorted(ask(connection, &line).items()), expected, "{line}");
        }
        for corners in [
            vec![(-5.0, 10.0), (30.0, 15.0), (12.0, 50.0)],
            vec![
                (0.0, 10.0),
                (35.0, 10.0),
                (35.0, 50.0),
                (20.0, 20.0),
                (0.0, 50.0),
            ],
        ] {
            let mut line = format!("GEOSEARCH areas BYPOLYGON {}", corners.len());
            for (longitude, latitude) in &corners {
                line += &format!(" {longitude} {latitude}");
            }
            let expected = names_where(&places, |east, north| is_in_polygon(&corners, east, north));
            assert!(expected.len() > 100, "{line}");
            assert_eq!(sorted(ask(connection, &line).items()), expected, "{line}");
        }
    });
}

#[test]
fn stored_places() {
    on_connection(|connection| {
        add(connection, "source", &PLACES);
        run(connection, "SET target text", OK);
        for (area, count, stored) in [
            (
                "FROMLONLAT 15 37 BYBOX 400 400 km ASC COUNT 3",
                ":3",
                "(Palermo 3479099956230698 Catania 3479447370796909 east 3481342659049484)",
            ),
            (
                "FROMLONLAT 15 37 BYBOX 400 400 km STOREDIST",
                ":4",
                "(Catania 56.4412578701582 Palermo 190.44242984775784 east 279.7403417843143 west 279.7404521356343)",
            ),
            (
                "storedist FROMLONLAT 15 37 BYRADIUS 200 mi COUNT 2 DESC",
                ":2",
                "(east 173.82302172587168 west 173.8230902951734)",
            ),
            (
                "BYPOLYGON 4 12 37 16 37 16 39 12 39",
                ":3",
                "(Palermo 3479099956230698 west 3479273021651468 Catania 3479447370796909)",
            ),
        ] {
            for target in ["new", "target"] {
                let line = format!("GEOSEARCHSTORE {target} source {area}");
                expect(connection, &line, count);
                expect(connection, &format!("TTL {target}"), ":-1");
                let line = format!("ZRANGE {target} 0 -1 WITHSCORES");
                expect(connection, &line, stored);
            }
            expect(connection, "DEL new", ":1");
            expect(connection, "EXPIRE target 5000", ":1");
        }
        expect(connection, "ZCARD source", ":4");
    });
}

#[test]
fn stored_without_a_result() {
    on_connection(|connection| {
        add(connection, "full", &PLACES);
        for line in [
            "GEOSEARCHSTORE emptied full FROMLONLAT 0 0 BYRADIUS 1 km",
            "GEOSEARCHSTORE emptied full FROMLONLAT 0 0 BYBOX 1 1 km STOREDIST",
            "GEOSEARCHSTORE emptied nowhere FROMLONLAT 0 0 BYRADIUS 1 km",
            "GEOSEARCHSTORE emptied nowhere FROMMEMBER nobody BYRADIUS 1 km",
        ] {
            run(connection, "SET emptied text", OK);
            for _ in 0..2 {
                expect(connection, line, ":0");
                expect(connection, "EXISTS emptied", ":0");
            }
        }
        run(connection, "SET kept text", OK);
        expect_each(
            connection,
            "GEOSEARCHSTORE kept",
            &[
                (
                    "full FROMMEMBER nobody BYRADIUS 1 km",
                    "-ERR member nobody does not exist",
                ),
                ("full FROMMEMBER Palermo BYRADIUS 1 yd", UNIT),
                ("kept FROMMEMBER Palermo BYRADIUS 1 km", WRONG_TYPE),
            ],
        );
        expect(connection, "GET kept", "text");
    });
}

#[test]
fn stored_over_the_source() {
    on_connection(|connection| {
        add(connection, "itself", &PLACES);
        let scores = "ZRANGE itself 0 -1 WITHSCORES";
        let line = "GEOSEARCHSTORE itself itself FROMLONLAT 15 37 BYRADIUS 200 km";
        for (end, stored) in [
            ("", "(Palermo 3479099956230698 Catania 3479447370796909)"),
            (
                " STOREDIST",
                "(Catania 56.4412578701582 Palermo 190.44242984775784)",
            ),
        ] {
            expect(connection, &format!("{line}{end}"), ":2");
            expect(connection, scores, stored);
        }
        expect(connection, line, ":0");
        expect(connection, "EXISTS itself", ":0");
    });
}

#[test]
fn watched_targets() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        add(first, "watch-source", &PLACES);
        let near = "watch-source FROMMEMBER Palermo BYRADIUS 1 km";
        let nothing = "watch-source FROMLONLAT 0 0 BYRADIUS 1 km";
        let missing = "watch-source FROMMEMBER nobody BYRADIUS 1 km";
        let [store, remove, fail] =
            [near, nothing, missing].map(|area| format!("GEOSEARCHSTORE watched {area}"));
        for (line, reply, is_changed) in [
            (&remove, ":0", false),
            (&store, ":1", true),
            (&store, ":1", true),
            (&fail, "-ERR member nobody does not exist", false),
            (&format!("GEOSEARCH {near}"), "(Palermo)", false),
            (&remove, ":0", true),
        ] {
            run(first, "WATCH watched watch-source", OK);
            expect(second, line, reply);
            run(first, "MULTI", OK);
            run(first, "PING", b"+QUEUED\r\n");
            let expected = if is_changed { "nothing" } else { "(+PONG)" };
            expect(first, "EXEC", expected);
        }
    });
}

#[test]
fn inside_a_transaction() {
    on_connection(|connection| {
        add(connection, "multi", &PLACES);
        run(connection, "MULTI", OK);
        for line in [
            "GEOSEARCH multi FROMMEMBER Palermo BYRADIUS 100 km ASC WITHDIST",
            "GEOSEARCHSTORE multi-target multi FROMMEMBER Palermo BYRADIUS 100 km",
            "GEOSEARCH multi FROMMEMBER Palermo BYRADIUS 1 yd",
            "GEOSEARCH multi-target FROMLONLAT 13 38 BYBOX 400 400 km ASC",
        ] {
            expect(connection, line, "+QUEUED");
        }
        let replies = format!("(((Palermo 0.0000) (west 91.4007)) :2 {UNIT} (Palermo west))");
        expect(connection, "EXEC", &replies);
        run(connection, "MULTI", OK);
        expect(connection, "GEOSEARCH multi", FEW_WORDS);
        expect(
            connection,
            "EXEC",
            "-EXECABORT Transaction discarded because of previous errors.",
        );
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        add(connection, "errors", &PLACES);
        run(connection, "SET errors-text text", OK);
        let no_center = "-ERR exactly one of FROMMEMBER or FROMLONLAT can be specified for";
        let no_shape = "-ERR exactly one of BYRADIUS, BYBOX and BYPOLYGON can be specified for";
        let count = "-ERR COUNT must be > 0";
        let member = "FROMMEMBER Palermo";
        let circle = "FROMMEMBER Palermo BYRADIUS 1 km";
        for (rest, reply) in [
            (
                "BYRADIUS 1 km ASC WITHDIST".into(),
                format!("{no_center} GEOSEARCH"),
            ),
            (
                format!("{member} ASC WITHDIST ASC"),
                format!("{no_shape} GEOSEARCH"),
            ),
            (format!("{circle} FROMLONLAT 1 1"), SYNTAX.into()),
            (format!("{circle} BYBOX 1 1 km"), SYNTAX.into()),
            (format!("{circle} BYPOLYGON 3 1 1 2 1 2 2"), SYNTAX.into()),
            (format!("{member} BYPOLYGON 3 1 1 2 1 2 2"), SYNTAX.into()),
            (format!("{circle} STOREDIST"), SYNTAX.into()),
            (format!("{circle} STORE other"), SYNTAX.into()),
            (format!("{circle} NOPE"), SYNTAX.into()),
            (format!("{circle} COUNT"), SYNTAX.into()),
            (format!("{circle} COUNT 0"), count.into()),
            (format!("{circle} COUNT -1"), count.into()),
            (
                format!("{circle} COUNT 1.5"),
                "-ERR value is not an integer or out of range".into(),
            ),
            (format!("{member} BYBOX 1 1"), SYNTAX.into()),
            (format!("{member} BYRADIUS 1 yd"), UNIT.into()),
            (format!("{member} BYBOX 1 1 yd"), UNIT.into()),
            (
                format!("{member} BYRADIUS -1 km"),
                "-ERR radius cannot be negative".into(),
            ),
            (
                format!("{member} BYRADIUS nan km"),
                "-ERR need numeric radius".into(),
            ),
            (
                format!("{member} BYBOX x 1 km"),
                "-ERR need numeric width".into(),
            ),
            (
                format!("{member} BYBOX 1 x km"),
                "-ERR need numeric height".into(),
            ),
            (
                format!("{member} BYBOX 1 -1 km"),
                "-ERR height or width cannot be negative".into(),
            ),
            ("FROMLONLAT x 0 BYRADIUS 1 km".into(), NOT_A_FLOAT.into()),
            (
                "FROMLONLAT 181 0 BYRADIUS 1 km".into(),
                "-ERR invalid longitude,latitude pair 181.000000,0.000000".into(),
            ),
            (
                "FROMLONLAT 0 86 BYRADIUS 1 km".into(),
                "-ERR invalid longitude,latitude pair 0.000000,86.000000".into(),
            ),
            ("BYPOLYGON 2 1 1 2 2".into(), FEW_CORNERS.into()),
            ("BYPOLYGON 4 1 1 2 1 2 2".into(), FEW_CORNERS.into()),
            (
                "BYPOLYGON x 1 1 2 1 2 2".into(),
                "-ERR invalid number of vertices".into(),
            ),
            ("BYPOLYGON 3 1 1 2 1 2 y".into(), NOT_A_FLOAT.into()),
            ("BYPOLYGON 3 1 1 2 1 2 2 km".into(), SYNTAX.into()),
            (format!("{member} BYRADIUS 1"), FEW_WORDS.into()),
        ] {
            expect(connection, &format!("GEOSEARCH errors {rest}"), &reply);
        }
        expect(connection, "GEOSEARCH", FEW_WORDS);
        let line = format!("GEOSEARCH errors-text {circle}");
        expect(connection, &line, WRONG_TYPE);
        for (rest, reply) in [
            (format!("{circle} WITHDIST"), STORE_EXTRAS.into()),
            (format!("{circle} WITHCOORD"), STORE_EXTRAS.into()),
            (format!("{circle} WITHHASH STOREDIST"), STORE_EXTRAS.into()),
            (format!("{circle} COUNT 0"), count.into()),
            (format!("{circle} STORE other"), SYNTAX.into()),
            (
                "BYRADIUS 1 km ASC COUNT 1".into(),
                format!("{no_center} GEOSEARCHSTORE"),
            ),
            (
                format!("{member} ASC COUNT 1"),
                format!("{no_shape} GEOSEARCHSTORE"),
            ),
            (format!("{member} BYRADIUS 1"), FEW_STORE_WORDS.into()),
        ] {
            let line = format!("GEOSEARCHSTORE errors-target errors {rest}");
            expect(connection, &line, &reply);
        }
        expect(connection, "EXISTS errors-target", ":0");
    });
}

#[test]
fn command_descriptions() {
    on_connection(|connection| {
        for (name, words, last_key) in [("geosearch", ":-7", ":1"), ("geosearchstore", ":-8", ":2")]
        {
            let Reply::List(commands) = ask(connection, &format!("COMMAND INFO {name}")) else {
                panic!("{name} is not described by a list");
            };
            let parts = commands[0].items();
            assert_eq!(parts[..2], [name, words]);
            assert_eq!(parts[3..6], [":1", last_key, ":1"], "{name}");
        }
    });
}
