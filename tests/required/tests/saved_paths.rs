use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, bulk, exchange, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(5);
const PATH: &[u8] = b"\0\x01\x02\xff";
const VALUE: &[u8] = b"v\0al\r\n\xff";
const MANY: usize = 600;

fn save_and_start_again(server: &OwnServer, connection: &mut Connection) -> Connection {
    run(connection, "SAVE", OK);
    server.kill();
    server.start_again();
    let mut connection = server.connect("started again: ");
    let deadline = Instant::now() + PATIENCE;
    while !is_loaded(&mut connection) {
        assert!(Instant::now() < deadline, "the keys are not loaded");
        sleep(Duration::from_millis(5));
    }
    connection
}

fn is_loaded(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let fields = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let fields = String::from_utf8(fields).unwrap();
    fields.lines().any(|line| line == "loading:0")
}

#[test]
fn paths_with_any_bytes_and_their_expiry_are_there_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let root = request(&[b"PHSET", b"tree", b"", b"FIELDS", b"1", b"root", b"top"]);
    exchange(&mut connection, &root, OK);
    let binary = request(&[b"PHSET", b"tree", PATH, b"FIELDS", b"1", b"field", VALUE]);
    exchange(&mut connection, &binary, OK);
    let line = "PHMSET lasting a FIELDS 1 f 1 a/b FIELDS 2 f 2 g 3 gone FIELDS 1 f 4";
    run(&mut connection, line, OK);
    run(&mut connection, "PHDEL lasting gone f", b":1\r\n");
    run(&mut connection, "PEXPIREAT tree 33177117420000", b":1\r\n");

    let mut connection = save_and_start_again(&server, &mut connection);
    run(&mut connection, "DBSIZE", b":2\r\n");
    run(&mut connection, "TYPE tree", b"+pathhash\r\n");
    run(&mut connection, "PHPATHCOUNT tree", b":2\r\n");
    run(&mut connection, "PEXPIRETIME tree", b":33177117420000\r\n");
    let root = request(&[b"PHGETALL", b"tree", b""]);
    exchange(&mut connection, &root, &array(&["root", "top"]));
    let binary = request(&[b"PHGET", b"tree", PATH, b"field"]);
    let value = [b"*1\r\n", &*bulk(VALUE)].concat();
    exchange(&mut connection, &binary, &value);
    run(&mut connection, "PHPATHCOUNT lasting", b":2\r\n");
    run(&mut connection, "PEXPIRETIME lasting", b":-1\r\n");
    let fields = array(&["f", "2", "g", "3"]);
    run(&mut connection, "PHGETALL lasting a/b", &fields);
    run(&mut connection, "PHSET lasting a/b FIELDS 1 f 5", OK);
}

#[test]
fn a_path_with_many_fields_is_there_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let pairs = (0..MANY).map(|number| format!(" f{number} v{number}"));
    let line = format!("PHSET tree path FIELDS {MANY}{}", pairs.collect::<String>());
    run(&mut connection, &line, OK);

    let mut connection = save_and_start_again(&server, &mut connection);
    run(&mut connection, "PHPATHCOUNT tree", b":1\r\n");
    let names: String = (0..MANY).map(|number| format!(" f{number}")).collect();
    let values: Vec<_> = (0..MANY).map(|number| format!("v{number}")).collect();
    let values: Vec<_> = values.iter().map(String::as_str).collect();
    let line = format!("PHGET tree path{names}");
    run(&mut connection, &line, &array(&values));
}
