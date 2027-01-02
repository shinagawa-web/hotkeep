use support::{Connection, OK, array, request, run, start_server, start_server_with};

const IMMUTABLE: &str = "can't set immutable config";

fn expect(connection: &mut Connection, name: &str, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {name}"),
        &array(&[name, value]),
    );
}

fn set(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = ["CONFIG", "SET"].iter().chain(words).collect();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let mut reply = String::new();
    while !reply.ends_with("\r\n") {
        reply.push(connection.receive_exactly(1)[0].into());
    }
    reply
}

fn refused(name: &str, reason: &str) -> String {
    format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - {reason}")
}

#[test]
fn the_value_that_a_setting_has_is_taken() {
    let server = start_server();
    let mut connection = server.connect("same: ");
    for words in [
        &["appendonly", "no"][..],
        &["AppendOnly", "NO"],
        &["save", ""],
        &["save", "", "maxmemory", "100mb", "appendonly", "no"],
    ] {
        assert_eq!(set(&mut connection, words).as_bytes(), OK, "{words:?}");
    }
    expect(&mut connection, "maxmemory", "104857600");
    expect(&mut connection, "appendonly", "no");
    expect(&mut connection, "save", "");
}

#[test]
fn a_wrong_value_changes_nothing() {
    let server = start_server();
    let mut connection = server.connect("wrong: ");
    for (name, value, reason) in [
        ("appendonly", "maybe", "argument must be "),
        ("save", "no", "Invalid save parameters\r\n"),
        ("save", "3000", "Invalid save parameters\r\n"),
        ("daemonize", "yes", IMMUTABLE),
        ("daemonize", "no", IMMUTABLE),
    ] {
        let reply = set(&mut connection, &["maxmemory", "100mb", name, value]);
        assert!(reply.starts_with(&refused(name, reason)), "{reply}");
    }
    expect(&mut connection, "maxmemory", "0");
}

#[test]
fn the_server_stays_in_front() {
    let path = std::env::temp_dir().join(format!("stays-{}.conf", std::process::id()));
    std::fs::write(&path, "daemonize no\nappendonly no\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap(), "--daemonize", "no"], &[]);
    let mut connection = server.connect("front: ");
    expect(&mut connection, "daemonize", "no");
    let described = "*1\r\n*6\r\n$4\r\nname\r\n$9\r\ndaemonize\r\n$4\r\ntype\r\n$4\r\nbool\r\n\
                     $5\r\nflags\r\n*1\r\n$9\r\nimmutable\r\n";
    run(
        &mut connection,
        "CONFIG INFO daemonize",
        described.as_bytes(),
    );
    run(&mut connection, "CONFIG REWRITE", OK);
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(written.starts_with("daemonize no\n"), "{written}");
}
