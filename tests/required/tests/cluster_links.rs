use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};
use support::{
    Connection, OK, OwnServer, request, run, start_cluster, start_server, start_server_with,
};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(10);
const FIELDS: [&str; 6] = [
    "direction",
    "node",
    "create-time",
    "events",
    "send-buffer-allocated",
    "send-buffer-used",
];

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive_text(connection: &mut Connection) -> String {
    let line = receive_line(connection);
    let length = line.strip_prefix('$').expect("not a text").parse::<usize>();
    let text = connection.receive_exactly(length.unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn ask_id(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLUSTER", b"MYID"]));
    receive_text(connection)
}

fn receive_link(connection: &mut Connection, head: &str) -> [String; 6] {
    assert_eq!(receive_line(connection), head);
    FIELDS.map(|field| {
        assert_eq!(receive_text(connection), field);
        if ["direction", "node", "events"].contains(&field) {
            return receive_text(connection);
        }
        let line = receive_line(connection);
        line.strip_prefix(':').expect("not a number").into()
    })
}

fn ask_links(connection: &mut Connection, head: &str) -> Vec<[String; 6]> {
    connection.send(&request(&[b"CLUSTER", b"LINKS"]));
    let line = receive_line(connection);
    let count = line.strip_prefix('*').expect("not a list").parse::<usize>();
    let count = count.unwrap();
    (0..count).map(|_| receive_link(connection, head)).collect()
}

fn now() -> u128 {
    let time = SystemTime::UNIX_EPOCH.elapsed().unwrap();
    time.as_millis()
}

fn wait_for_links(connection: &mut Connection, head: &str, wanted: &[(&str, &str)]) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let links = ask_links(connection, head);
        let mut shown: Vec<_> = links.iter().map(|link| (&*link[0], &*link[1])).collect();
        shown.sort();
        if shown == wanted {
            links.iter().for_each(check_values);
            return;
        }
        assert!(Instant::now() < deadline, "the links are {shown:?}");
        sleep(PAUSE);
    }
}

fn check_values([_, _, created, events, allocated, used]: &[String; 6]) {
    let created: u128 = created.parse().unwrap();
    assert!((now() - 60_000..=now()).contains(&created), "{created}");
    assert!(["", "r", "w", "rw"].contains(&&**events), "{events}");
    let [allocated, used] = [allocated, used].map(|size| size.parse::<u64>().unwrap());
    assert!(used <= allocated, "{used} of {allocated}");
}

fn start_alone() -> OwnServer {
    let port = support::free_port().unwrap().to_string();
    start_server_with(&["--cluster-enabled", "yes", "--cluster-port", &port], &[])
}

fn find_file(connection: &mut Connection) -> PathBuf {
    connection.send(&request(&[b"CONFIG", b"GET", b"dir"]));
    assert_eq!(receive_line(connection), "*2");
    assert_eq!(receive_text(connection), "dir");
    PathBuf::from(receive_text(connection)).join("nodes.conf")
}

#[test]
fn links_go_to_and_come_from_every_other_server() {
    let servers = start_cluster(3);
    let mut connections: Vec<_> = servers.iter().map(|server| server.connect("")).collect();
    let mut others: Vec<_> = connections[1..].iter_mut().map(ask_id).collect();
    others.sort();
    let [first, second] = [&*others[0], &*others[1]];
    let wanted = [
        ("from", first),
        ("from", second),
        ("to", first),
        ("to", second),
    ];
    wait_for_links(&mut connections[0], "*12", &wanted);
    connections[0].send(&request(&[b"HELLO", b"3"]));
    connections[0].send(&request(&[b"PING"]));
    while receive_line(&mut connections[0]) != "+PONG" {}
    wait_for_links(&mut connections[0], "%6", &wanted);
}

#[test]
fn links_of_a_server_that_ends_go_away() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("");
    let id = ask_id(&mut servers[1].connect(""));
    wait_for_links(&mut connection, "*12", &[("from", &id), ("to", &id)]);
    servers[1].kill();
    wait_for_links(&mut connection, "*12", &[]);
}

#[test]
fn a_server_alone_has_no_links() {
    let server = start_alone();
    let mut connection = server.connect("");
    run(&mut connection, "CLUSTER LINKS", b"*0\r\n");
    let error = b"-ERR wrong number of arguments for 'cluster|links' command\r\n";
    run(&mut connection, "CLUSTER LINKS all", error);
}

#[test]
fn saveconfig_writes_the_file_at_once() {
    let server = start_alone();
    let mut connection = server.connect("");
    let file = find_file(&mut connection);
    run(&mut connection, "CLUSTER SAVECONFIG", OK);
    let before = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    run(&mut connection, "CLUSTER SAVECONFIG", OK);
    assert!(
        fs::read(&file).unwrap() == before,
        "the file is another one"
    );
    let error = b"-ERR wrong number of arguments for 'cluster|saveconfig' command\r\n";
    run(&mut connection, "CLUSTER SAVECONFIG now", error);
}

#[test]
fn saveconfig_tells_that_the_file_cannot_be_written() {
    let server = start_alone();
    let mut connection = server.connect("");
    let file = find_file(&mut connection);
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let error = b"-ERR error saving the cluster node config: Is a directory\r\n";
    run(&mut connection, "CLUSTER SAVECONFIG", error);
    fs::remove_dir(&file).unwrap();
    run(&mut connection, "CLUSTER SAVECONFIG", OK);
    assert!(fs::metadata(&file).unwrap().is_file());
}

#[test]
fn help_names_both_subcommands() {
    let server = start_alone();
    let mut connection = server.connect("");
    connection.send(&request(&[b"CLUSTER", b"HELP"]));
    let line = receive_line(&mut connection);
    let count: usize = line[1..].parse().unwrap();
    let lines: Vec<_> = (0..count).map(|_| receive_line(&mut connection)).collect();
    for name in ["+LINKS", "+SAVECONFIG"] {
        assert!(lines.iter().any(|line| line == name), "{name} is missing");
    }
}

#[test]
fn both_need_a_cluster() {
    let server = start_server();
    let mut connection = server.connect("");
    for line in ["CLUSTER LINKS", "CLUSTER SAVECONFIG"] {
        let error = b"-ERR This instance has cluster support disabled\r\n";
        run(&mut connection, line, error);
    }
}
