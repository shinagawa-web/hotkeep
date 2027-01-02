use std::env;
use std::path::Path;
use std::process::{Command, Stdio};
use support::{Connection, OK, array, free_port, request, run, start_server_with};

const USUAL: [&str; 2] = ["dump.rdb", "hotkeep.data"];
const NAME: &str = "kept here.data";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_setting(connection: &mut Connection, name: &str) -> String {
    connection.send(&request(&[b"CONFIG", b"GET", name.as_bytes()]));
    let lines = [(); 5].map(|()| receive_line(connection));
    assert_eq!(lines[2], name);
    lines[4].clone()
}

#[test]
fn a_file_of_another_name() {
    let twice = ["--dbfilename", "first.data", "--dbfilename", NAME];
    let server = start_server_with(&twice, &[]);
    let mut connection = server.connect("");
    let shown = array(&["dbfilename", NAME]);
    run(&mut connection, "CONFIG GET dbfilename", &shown);
    run(&mut connection, "SET key value", OK);
    run(&mut connection, "SAVE", OK);
    let directory = read_setting(&mut connection, "dir");
    let directory = Path::new(&directory);
    assert!(directory.join(NAME).is_file());
    for usual in USUAL {
        assert!(!directory.join(usual).exists(), "{usual}");
    }
    server.start_again();
    let mut connection = server.connect("again");
    run(&mut connection, "GET key", b"$5\r\nvalue\r\n");
}

#[test]
fn the_usual_name_stays() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    let usual = read_setting(&mut connection, "dbfilename");
    assert!(USUAL.contains(&&*usual), "{usual}");
    for name in ["other.data", &usual] {
        let line = format!("CONFIG SET maxmemory 100mb dbfilename {name}");
        run(
            &mut connection,
            &line,
            b"-ERR CONFIG SET failed (possibly related to argument 'dbfilename') - \
              can't set protected config\r\n",
        );
    }
    assert_eq!(read_setting(&mut connection, "maxmemory"), "0");
    run(&mut connection, "SAVE", OK);
    let directory = read_setting(&mut connection, "dir");
    assert!(Path::new(&directory).join(usual).is_file());
    run(
        &mut connection,
        "CONFIG INFO dbfilename",
        b"*1\r\n*6\r\n$4\r\nname\r\n$10\r\ndbfilename\r\n$4\r\ntype\r\n$6\r\nstring\r\n\
          $5\r\nflags\r\n*1\r\n$9\r\nprotected\r\n",
    );
}

#[test]
fn a_name_that_is_a_path_stops_the_start() {
    for name in ["", ".", "..", "a/b", "/b", "b/"] {
        let port = free_port().unwrap().to_string();
        let ended = Command::new(env::var_os("SERVER_BIN").unwrap())
            .args(["--port", &port, "--dbfilename", name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        assert!(!ended.unwrap().success(), "{name}");
    }
}

#[test]
fn several_settings_change_together_or_not_at_all() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    let names = [
        "maxmemory",
        "repl-backlog-size",
        "save",
        "maxmemory-clients",
    ];
    let before = names.map(|name| read_setting(&mut connection, name));
    let set = |connection: &mut Connection, values: &[&str], reply: &[u8]| {
        let pairs = names
            .iter()
            .zip(values)
            .flat_map(|(name, value)| [name, value]);
        let words = ["CONFIG", "SET"].into_iter().chain(pairs.copied());
        let words: Vec<_> = words.map(str::as_bytes).collect();
        connection.send(&request(&words));
        connection.expect_reply(reply);
    };
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'maxmemory-clients') - \
        percentage argument must be less or equal to 100\r\n";
    set(
        &mut connection,
        &["10000001", "10000002", "3000 5", "200%"],
        error,
    );
    assert_eq!(
        names.map(|name| read_setting(&mut connection, name)),
        before
    );
    let values = ["10000001", "10000002", "3000 5", "10%"];
    set(&mut connection, &values, OK);
    assert_eq!(
        names.map(|name| read_setting(&mut connection, name)),
        values
    );
    set(
        &mut connection,
        &before.each_ref().map(|value| &**value),
        OK,
    );
    assert_eq!(
        names.map(|name| read_setting(&mut connection, name)),
        before
    );
}

#[test]
fn several_names_at_once() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    let line = "CONFIG GET maxmemory maxmemory* bind *of";
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let count: usize = receive_line(&mut connection)[1..].parse().unwrap();
    let mut names: Vec<_> = (0..count / 2)
        .map(|_| [(); 4].map(|()| receive_line(&mut connection))[1].clone())
        .collect();
    names.sort();
    let all = names.len();
    names.dedup();
    assert_eq!(names.len(), all);
    for name in [
        "bind",
        "maxmemory",
        "maxmemory-clients",
        "maxmemory-samples",
        "replicaof",
        "slaveof",
    ] {
        assert!(
            names.iter().any(|known| known == name),
            "{name} in {names:?}"
        );
    }
}
