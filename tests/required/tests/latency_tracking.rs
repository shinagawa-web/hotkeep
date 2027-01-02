use std::fs;
use support::start_server_with;
use support::{Connection, OK, OwnServer, array, free_port, request, run, start_server};

const NAME: &str = "latency-tracking";

fn read_bulk(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&line[1..]).unwrap().trim_end();
    let mut text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    text.truncate(text.len() - 2);
    String::from_utf8(text).unwrap()
}

fn info(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    read_bulk(connection)
}

fn switch(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

fn expect(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn noted(server: &OwnServer, name: &str) -> usize {
    let mut connection = server.connect("histogram");
    connection.send(&request(&[b"LATENCY", b"HISTOGRAM", name.as_bytes()]));
    connection.send(&request(&[b"PING"]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let after = reply.split_once("calls\r\n:").map(|(_, after)| after);
    after.map_or(0, |after| {
        after.split_once('\r').unwrap().0.parse().unwrap()
    })
}

#[test]
fn read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&mut connection, "yes");
    for (given, shown) in [("no", "no"), ("YES", "yes"), ("No", "no")] {
        switch(&mut connection, given);
        expect(&mut connection, shown);
    }
    for wrong in ["maybe", "1", "0"] {
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument '{NAME}') - \
             argument must be 'yes' or 'no'\r\n"
        );
        let line = format!("CONFIG SET {NAME} {wrong}");
        run(&mut connection, &line, error.as_bytes());
        expect(&mut connection, "no");
    }
    run(
        &mut connection,
        "CONFIG INFO latency-tracking",
        b"*1\r\n*6\r\n$4\r\nname\r\n$16\r\nlatency-tracking\r\n$4\r\ntype\r\n$4\r\nbool\r\n\
          $5\r\nflags\r\n*0\r\n",
    );
}

#[test]
fn nothing_is_noted_while_it_is_off() {
    let server = start_server();
    let mut connection = server.connect("");
    let call = |connection: &mut Connection| {
        run(connection, "SET key v", OK);
        let get = request(&[b"GET", b"key"]);
        connection.send(&get.repeat(3));
        connection.expect_reply(&b"$1\r\nv\r\n".repeat(3));
        run(connection, "LPUSH list a b", b":2\r\n");
        run(connection, "DEL list", b":1\r\n");
        run(connection, "MULTI", OK);
        run(connection, "STRLEN key", b"+QUEUED\r\n");
        run(connection, "EXEC", b"*1\r\n:1\r\n");
        let script: &[u8] = b"return server.call('APPEND', KEYS[1], '')";
        connection.send(&request(&[b"EVAL", script, b"1", b"key"]));
        connection.expect_reply(b":1\r\n");
    };
    let names = ["set", "get", "lpush", "del", "strlen", "append", "eval"];
    let list = || names.map(|name| noted(&server, name));
    call(&mut connection);
    let before = [1, 3, 1, 1, 1, 1, 1];
    assert_eq!(list(), before);
    switch(&mut connection, "no");
    call(&mut connection);
    assert_eq!(list(), before);
    assert_eq!(noted(&server, "config|set"), 0);
    assert_eq!(info(&mut connection, "latencystats"), "# Latencystats\r\n");
    let counted = info(&mut connection, "commandstats");
    assert!(counted.contains("cmdstat_get:calls=6,"), "{counted}");
    switch(&mut connection, "yes");
    assert_eq!(noted(&server, "config|set"), 1);
    let shown = info(&mut connection, "latencystats");
    assert!(
        shown.contains("\r\nlatency_percentiles_usec_get:p50="),
        "{shown}"
    );
    call(&mut connection);
    assert_eq!(list(), before.map(|count| 2 * count));
}

#[test]
fn from_the_file_and_the_arguments() {
    let server = start_server_with(&["--latency-tracking", "no"], &[]);
    expect(&mut server.connect(""), "no");
    let name = format!("hotkeep-latency-tracking-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(name);
    fs::write(&path, "latency-tracking no\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, "no");
    run(&mut connection, "GET key", b"$-1\r\n");
    assert_eq!(noted(&server, "get"), 0);
    switch(&mut connection, "yes");
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some("latency-tracking yes"));
}
