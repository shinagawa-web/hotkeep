use support::{array, check, exchange, on_connection, request, run};

const FIVE: &[u8] = b":5\r\n";
const THREE: &[u8] = b":3\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR min or max is not a float\r\n";

fn add_five(key: &str) {
    check(&[(&format!("ZADD {key} 0 a 1 b 2 c 3 d 4 e"), FIVE)]);
}

fn check_bounds(command: &str, min: &str, max: &str, options: &[&str], reply: &[u8]) {
    let key = command.to_lowercase();
    println!("{command} {min:?} {max:?} {options:?}");
    let mut words = vec![command, &key, min, max];
    words.extend(options);
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply));
}

#[test]
fn zcount_with_a_space_in_front() {
    add_five("zcount");
    for space in [" ", "\t", "\n", "\x0b", "\x0c", "\r", "  ", " \t\n"] {
        let min = format!("{space}1");
        let max = format!("{space}3");
        check_bounds("ZCOUNT", &min, &max, &[], THREE);
        check_bounds("ZCOUNT", &format!("({min}"), &max, &[], b":2\r\n");
    }
    check_bounds("ZCOUNT", " -inf", " inf", &[], FIVE);
    for min in [" (1", "1 ", " ", "( ", "\u{a0}1"] {
        check_bounds("ZCOUNT", min, "3", &[], NOT_A_FLOAT);
    }
}

#[test]
fn zrangebyscore_with_a_space_in_front() {
    add_five("zrangebyscore");
    let reply = array(&["b", "c", "d"]);
    check_bounds("ZRANGEBYSCORE", " 1", " 3", &[], &reply);
}

#[test]
fn zrevrangebyscore_with_a_space_in_front() {
    add_five("zrevrangebyscore");
    let reply = array(&["d", "c", "b"]);
    check_bounds("ZREVRANGEBYSCORE", " 3", " 1", &[], &reply);
}

#[test]
fn zrange_byscore_with_a_space_in_front() {
    add_five("zrange");
    let reply = array(&["b", "c", "d"]);
    check_bounds("ZRANGE", " 1", " 3", &["BYSCORE"], &reply);
    let reply = array(&["d", "c", "b"]);
    check_bounds("ZRANGE", " 3", " 1", &["BYSCORE", "REV"], &reply);
}

#[test]
fn zremrangebyscore_with_a_space_in_front() {
    add_five("zremrangebyscore");
    check_bounds("ZREMRANGEBYSCORE", " 1", " 3", &[], THREE);
    check(&[("ZRANGE zremrangebyscore 0 -1", &array(&["a", "e"]))]);
}

const PLACES: [(&str, &str); 9] = [
    ("centre", "5.625 61.13"),
    ("north", "5.625 64"),
    ("south", "5.625 58.26"),
    ("east", "11.7 61.13"),
    ("west", "-0.45 61.13"),
    ("north-east", "11.7 64"),
    ("north-west", "-0.45 64"),
    ("south-east", "11.7 58.26"),
    ("south-west", "-0.45 58.26"),
];

fn check_places(key: &str, commands: &[&str]) {
    on_connection(|connection| {
        let mut line = format!("GEOADD {key}");
        for (name, place) in PLACES {
            line += &format!(" {place} {name}");
        }
        run(connection, &line, b":9\r\n");
        let names = array(&PLACES.map(|(name, _)| name));
        for command in commands {
            println!("{command}");
            run(connection, &command.replace("KEY", key), &names);
        }
    });
}

#[test]
fn georadiusbymember_without_an_order() {
    check_places(
        "georadiusbymember",
        &[
            "GEORADIUSBYMEMBER KEY centre 530 km",
            "GEORADIUSBYMEMBER_RO KEY centre 530 km",
        ],
    );
}

#[test]
fn georadius_without_an_order() {
    check_places(
        "georadius",
        &[
            "GEORADIUS KEY 5.625 61.13 530 km",
            "GEORADIUS_RO KEY 5.625 61.13 530 km",
        ],
    );
}

#[test]
fn geosearch_byradius_without_an_order() {
    check_places(
        "byradius",
        &[
            "GEOSEARCH KEY FROMMEMBER centre BYRADIUS 530 km",
            "GEOSEARCH KEY FROMLONLAT 5.625 61.13 BYRADIUS 530 km",
        ],
    );
}

#[test]
fn geosearch_bybox_without_an_order() {
    check_places(
        "bybox",
        &[
            "GEOSEARCH KEY FROMMEMBER centre BYBOX 800 700 km",
            "GEOSEARCH KEY FROMLONLAT 5.625 61.13 BYBOX 800 700 km",
        ],
    );
}

#[test]
fn geosearch_bypolygon_without_an_order() {
    check_places(
        "bypolygon",
        &["GEOSEARCH KEY BYPOLYGON 4 -0.6 58.1 11.85 58.1 11.85 64.1 -0.6 64.1"],
    );
}
