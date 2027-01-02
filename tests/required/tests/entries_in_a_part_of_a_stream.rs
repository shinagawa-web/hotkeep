use support::{Connection, OK, array, request, run, start_server, start_server_with};

const NAME: &str = "stream-node-max-entries";

fn expect(connection: &mut Connection, value: &str) {
    let shown = array(&[NAME, value]);
    run(connection, &format!("CONFIG GET {NAME}"), &shown);
}

// A trim with ~ removes only whole parts.
fn expect_trimmed(connection: &mut Connection, count: usize, most: usize, removed: usize) {
    for number in 1..=count {
        let id = format!("{number}-0");
        let reply = format!("${}\r\n{id}\r\n", id.len());
        run(
            connection,
            &format!("XADD stream {id} f v"),
            reply.as_bytes(),
        );
    }
    let reply = format!(":{removed}\r\n");
    let trim = format!("XTRIM stream MAXLEN ~ {most}");
    run(connection, &trim, reply.as_bytes());
    let reply = format!(":{}\r\n", count - removed);
    run(connection, "XLEN stream", reply.as_bytes());
    run(connection, "DEL stream", b":1\r\n");
}

#[test]
fn a_part_has_as_many_entries_as_the_setting_says() {
    let server = start_server();
    let mut connection = server.connect("parts: ");
    expect(&mut connection, "100");
    expect_trimmed(&mut connection, 250, 120, 100);
    for (value, count, most, removed) in [
        ("5", 23, 11, 10),
        ("1", 23, 11, 12),
        ("0", 150, 11, 0),
        ("9223372036854775807", 150, 11, 0),
        ("120", 250, 125, 120),
    ] {
        run(&mut connection, &format!("CONFIG SET {NAME} {value}"), OK);
        expect(&mut connection, value);
        expect_trimmed(&mut connection, count, most, removed);
    }
}

#[test]
fn a_stream_keeps_the_parts_that_it_has() {
    let server = start_server_with(&["--stream-node-max-entries", "2"], &[]);
    let mut connection = server.connect("kept: ");
    expect(&mut connection, "2");
    for number in 1..=8 {
        if number == 5 {
            run(&mut connection, &format!("CONFIG SET {NAME} 4"), OK);
        }
        let reply = format!("$3\r\n{number}-0\r\n");
        let line = format!("XADD stream {number}-0 f v");
        run(&mut connection, &line, reply.as_bytes());
    }
    run(&mut connection, "XTRIM stream MAXLEN ~ 5", b":2\r\n");
    run(&mut connection, "XTRIM stream MAXLEN ~ 1", b":4\r\n");
}

#[test]
fn a_wrong_number_is_refused() {
    let server = start_server();
    let mut connection = server.connect("wrong: ");
    let start = format!("-ERR CONFIG SET failed (possibly related to argument '{NAME}') - ");
    for (value, reason) in [
        (
            "-1",
            "argument must be between 0 and 9223372036854775807 inclusive",
        ),
        ("x", "argument couldn't be parsed into an integer"),
    ] {
        let line = format!("CONFIG SET maxmemory 100mb {NAME} {value}");
        let error = format!("{start}{reason}\r\n");
        run(&mut connection, &line, error.as_bytes());
    }
    expect(&mut connection, "100");
    run(
        &mut connection,
        "CONFIG GET maxmemory",
        &array(&["maxmemory", "0"]),
    );
    let described = "*1\r\n*8\r\n$4\r\nname\r\n$23\r\nstream-node-max-entries\r\n$4\r\ntype\r\n\
                     $7\r\nnumeric\r\n$5\r\nflags\r\n*0\r\n$5\r\nrange\r\n\
                     *2\r\n$1\r\n0\r\n$19\r\n9223372036854775807\r\n";
    let words = [&b"CONFIG"[..], b"INFO", NAME.as_bytes()];
    connection.send(&request(&words));
    connection.expect_reply(described.as_bytes());
}

#[test]
fn the_number_is_written_to_the_file() {
    let path = std::env::temp_dir().join(format!("entries-{}.conf", std::process::id()));
    std::fs::write(&path, "stream-node-max-entries 7\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("file: ");
    expect(&mut connection, "7");
    run(&mut connection, &format!("CONFIG SET {NAME} 9"), OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(
        written.starts_with("stream-node-max-entries 9\n"),
        "{written}"
    );
}
