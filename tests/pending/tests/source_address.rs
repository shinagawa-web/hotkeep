use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, bulk, free_port, request, run, start_server,
    start_server_with,
};

const NAME: &str = "bind-source-addr";
const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);

fn ask(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&line[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn set(connection: &mut Connection, value: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        value.as_bytes(),
    ]));
    connection.expect_reply(OK);
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn wait_for(connection: &mut Connection, words: &[&str], wanted: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let text = ask(connection, words);
        if text.contains(wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "{wanted} is not in {text}");
        sleep(PAUSE);
    }
}

fn expect_replica(primary: &OwnServer, address: &str) {
    let wanted = format!("slave0:ip={address},");
    let connection = &mut primary.connect("primary: ");
    wait_for(connection, &["INFO", "replication"], &wanted);
    let replicas = ask(connection, &["CLIENT", "LIST", "TYPE", "replica"]);
    let start = format!(" addr={address}:");
    let mut lines = replicas.lines().filter(|line| !line.is_empty());
    assert!(lines.all(|line| line.contains(&start)), "{replicas}");
}

#[test]
fn a_replica_connects_from_the_address() {
    let primary = start_server();
    let port = primary.port().to_string();
    let replica = start_server_with(
        &[
            &format!("--{NAME}"),
            "127.0.0.9",
            "--replicaof",
            "127.0.0.1",
            &port,
        ],
        &[],
    );
    expect_replica(&primary, "127.0.0.9");
    let connection = &mut replica.connect("replica: ");
    for (value, address) in [
        ("127.0.0.8", "127.0.0.8"),
        ("bad", "127.0.0.1"),
        ("127.0.0.7", "127.0.0.7"),
        ("203.0.113.5", "127.0.0.1"),
        ("127.0.0.6", "127.0.0.6"),
        ("::1", "127.0.0.1"),
        ("127.0.0.5", "127.0.0.5"),
        ("", "127.0.0.1"),
    ] {
        set(connection, value);
        run(connection, "REPLICAOF NO ONE", OK);
        run(connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
        let wanted = "master_link_status:up";
        wait_for(connection, &["INFO", "replication"], wanted);
        expect_replica(&primary, address);
    }
}

#[test]
fn a_server_of_a_cluster_connects_from_the_address() {
    let start = |more: &[&str]| {
        let bus = free_port().unwrap().to_string();
        let first = ["--cluster-enabled", "yes", "--cluster-port", &bus];
        (start_server_with(&[&first, more].concat(), &[]), bus)
    };
    let (one, bus) = start(&[]);
    let (other, other_bus) = start(&["--bind-source-addr", "127.0.0.9"]);
    let connection = &mut other.connect("other: ");
    let port = one.port();
    run(
        connection,
        &format!("CLUSTER MEET 127.0.0.1 {port} {bus}"),
        OK,
    );
    let wanted = format!(" 127.0.0.9:{}@{other_bus} ", other.port());
    wait_for(&mut one.connect("one: "), &["CLUSTER", "NODES"], &wanted);
}

#[test]
fn in_the_file_and_described() {
    let folder = std::env::temp_dir().join(format!("hotkeep-source-{}", free_port().unwrap()));
    fs::create_dir(&folder).unwrap();
    let file = folder.join("main.conf");
    fs::write(&file, format!("{NAME} 127.0.0.4\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    let connection = &mut server.connect("");
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, "127.0.0.4"]),
    );
    set(connection, "127.0.0.3");
    run(connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&file).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    let wanted = format!("{NAME} \"127.0.0.3\"\n");
    assert!(text.starts_with(&wanted), "{text}");
    let texts = ["name", NAME, "type", "string", "flags"].map(|text| bulk(text.as_bytes()));
    let wanted = [b"*1\r\n*6\r\n", &*texts.concat(), b"*0\r\n"].concat();
    run(connection, &format!("CONFIG INFO {NAME}"), &wanted);
}
