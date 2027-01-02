use std::fs;
use support::{Connection, OK, array, free_port, request, run, start_server, start_server_with};

const NAMES: [&str; 2] = ["replica-priority", "slave-priority"];
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 0 and 2147483647 inclusive";

fn expect(connection: &mut Connection, value: &str) {
    for name in NAMES {
        let line = format!("CONFIG GET {name}");
        run(connection, &line, &array(&[name, value]));
    }
}

fn shown(connection: &mut Connection) -> Option<String> {
    connection.send(&request(&[b"INFO", b"replication"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&line[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let found = lines.find_map(|line| line.strip_prefix("slave_priority:"));
    found.map(String::from)
}

#[test]
fn read_and_changed_by_both_names() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&mut connection, "100");
    for (name, value) in [(NAMES[0], "0"), (NAMES[1], "7"), (NAMES[0], "2147483647")] {
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        expect(&mut connection, value);
    }
    for name in NAMES {
        for (value, reason) in [("-1", LIMITS), ("2147483648", LIMITS), ("often", NO_NUMBER)] {
            let start = "-ERR CONFIG SET failed (possibly related to argument";
            let error = format!("{start} '{name}') - {reason}\r\n");
            let line = format!("CONFIG SET {name} {value}");
            run(&mut connection, &line, error.as_bytes());
        }
    }
    expect(&mut connection, "2147483647");
    run(
        &mut connection,
        "CONFIG INFO slave-priority",
        b"*1\r\n*10\r\n$4\r\nname\r\n$14\r\nslave-priority\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*1\r\n$5\r\nalias\r\n$5\r\nalias\r\n$16\r\nreplica-priority\r\n\
          $5\r\nrange\r\n*2\r\n$1\r\n0\r\n$10\r\n2147483647\r\n",
    );
}

#[test]
fn shown_by_a_replica() {
    let primary = start_server();
    let port = primary.port().to_string();
    let arguments = ["--replicaof", "127.0.0.1", &port, "--slave-priority", "7"];
    let replica = start_server_with(&arguments, &[]);
    let mut connection = replica.connect("");
    assert_eq!(shown(&mut connection).as_deref(), Some("7"));
    run(&mut connection, "CONFIG SET replica-priority 0", OK);
    assert_eq!(shown(&mut connection).as_deref(), Some("0"));
    assert_eq!(shown(&mut primary.connect("")), None);
}

#[test]
fn from_the_file_by_both_names() {
    for name in NAMES {
        let file = format!("hotkeep-{name}-{}", free_port().unwrap());
        let path = std::env::temp_dir().join(file);
        fs::write(&path, format!("{name} 3\n")).unwrap();
        let server = start_server_with(&[path.to_str().unwrap()], &[]);
        let mut connection = server.connect("");
        expect(&mut connection, "3");
        run(&mut connection, "CONFIG SET slave-priority 4", OK);
        run(&mut connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(text.lines().next(), Some("replica-priority 4"));
    }
}
