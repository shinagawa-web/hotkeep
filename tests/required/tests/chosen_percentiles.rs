use std::fs;
use support::{Connection, OK, array, bulk, free_port, request, run, start_server};
use support::{launch_server, start_server_with};

const NAME: &str = "latency-tracking-info-percentiles";
const INVALID: &str = "Invalid latency-tracking-info-percentiles parameters";
const LIMITS: &str = "latency-tracking-info-percentiles parameters should sit between [0.0,100.0]";

fn expect(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn choose(connection: &mut Connection, value: &str, reply: &str) {
    let words = [b"CONFIG", &b"SET"[..], NAME.as_bytes(), value.as_bytes()];
    connection.send(&request(&words));
    connection.expect_reply(reply.as_bytes());
}

fn shown(connection: &mut Connection) -> Vec<String> {
    connection.send(&request(&[b"INFO", b"latencystats"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&line[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let start = "latency_percentiles_usec_set:";
    let mut lines = text.lines();
    let found = lines.find_map(|line| line.strip_prefix(start)).unwrap();
    let parts = found.split(',').filter(|part| !part.is_empty());
    parts
        .map(|part| {
            let (name, time) = part.split_once('=').unwrap();
            assert!(time.parse::<f64>().unwrap() >= 0.0, "{part}");
            name.into()
        })
        .collect()
}

#[test]
fn shown_as_chosen() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET key v", OK);
    expect(&mut connection, "50 99 99.9");
    assert_eq!(shown(&mut connection), ["p50", "p99", "p99.9"]);
    for (given, kept, names) in [
        ("50", "50", &["p50"][..]),
        ("0 100.0", "0 100", &["p0", "p100"]),
        ("99.95 1 1", "99.95 1 1", &["p99.95", "p1", "p1"]),
        ("33.333333333 1e1", "33.333333 10", &["p33.333333", "p10"]),
        ("+5 .5 5.", "5 0.5 5", &["p5", "p0.5", "p5"]),
        ("", "", &[]),
        ("99.999999", "99.999999", &["p99.999999"]),
    ] {
        choose(&mut connection, given, "+OK\r\n");
        expect(&mut connection, kept);
        assert_eq!(shown(&mut connection), names, "{given}");
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    for (value, reason) in [
        ("101", LIMITS),
        ("50 -1", LIMITS),
        ("inf", LIMITS),
        ("often", INVALID),
        ("50 often", INVALID),
        ("50  60", INVALID),
        (" 50", INVALID),
        ("nan", INVALID),
        ("5,6", INVALID),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        choose(&mut connection, value, &error);
        expect(&mut connection, "50 99 99.9");
    }
}

#[test]
fn described() {
    let server = start_server();
    let words = [&b"name"[..], NAME.as_bytes(), b"type", b"special", b"flags"];
    let words: Vec<u8> = words.iter().flat_map(|word| bulk(word)).collect();
    let reply = [b"*1\r\n*6\r\n", &words[..], &array(&["multi-arg"])].concat();
    let line = format!("CONFIG INFO {NAME}");
    run(&mut server.connect(""), &line, &reply);
}

#[test]
fn from_the_file_and_the_arguments() {
    let name = format!("--{NAME}");
    for (values, kept) in [
        (&["50", "99.5"][..], "50 99.5"),
        (&["50 99.5"], "50 99.5"),
        (&[""], ""),
        (&[], ""),
    ] {
        let server = start_server_with(&[&[&*name], values].concat(), &[]);
        expect(&mut server.connect(""), kept);
    }
    let file = format!("hotkeep-percentiles-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, format!("{NAME} 50 99.5 10\n")).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, "50 99.5 10");
    for (value, written) in [("1 2.50", "1 2.5"), ("", "\"\"")] {
        choose(&mut connection, value, "+OK\r\n");
        run(&mut connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().next(), Some(&*format!("{NAME} {written}")));
    }
    fs::remove_file(&path).unwrap();
}

#[test]
fn no_start_with_wrong_values() {
    let name = format!("--{NAME}");
    for values in [&["101"][..], &["50", "x"], &["50 99", "3"]] {
        let arguments = [&[&*name], values].concat();
        let server = launch_server(free_port().unwrap(), &arguments, &[]);
        let status = (0..1000).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            server.ended()
        });
        assert!(!status.unwrap().success(), "{values:?}");
    }
}
