use std::fmt::Debug;
use std::net::{Ipv4Addr, TcpListener};
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);
const NODE_TIMEOUT: &str = "1000";
const FIRST_CLUSTER_PORT: u32 = 12_000;
const CLUSTER_PORTS: u32 = 20_000;
const FOO: &str = "12182";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served";
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];
const WITHOUT_FOO: &str = "10923-12181 12183-16383";
const TIME_TO_RELEASE: Duration = Duration::from_millis(1600);

static CLUSTER_PORT_NUMBER: AtomicU32 = AtomicU32::new(0);

struct Member {
    server: OwnServer,
    cluster_port: u16,
    id: String,
}

fn free_cluster_port() -> u16 {
    loop {
        let number = CLUSTER_PORT_NUMBER.fetch_add(1, Ordering::Relaxed);
        let place = process::id().wrapping_mul(101).wrapping_add(number);
        let port = (FIRST_CLUSTER_PORT + place % CLUSTER_PORTS) as u16;
        if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

fn start_member() -> Member {
    let cluster_port = free_cluster_port();
    let arguments = [
        "--cluster-enabled",
        "yes",
        "--cluster-config-file",
        "cluster.conf",
        "--cluster-node-timeout",
        NODE_TIMEOUT,
        "--cluster-port",
        &cluster_port.to_string(),
        "--cluster-require-full-coverage",
        "no",
        "--cluster-allow-replica-migration",
        "no",
    ];
    let mut member = Member {
        server: start_server_with(&arguments, &[]),
        cluster_port,
        id: String::new(),
    };
    member.id = member.ask("CLUSTER MYID");
    member
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn ask_words(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    let line = receive_line(connection);
    match line.strip_prefix('$').map(str::parse::<usize>) {
        Some(Ok(length)) => {
            let mut text = connection.receive_exactly(length + 2);
            text.truncate(length);
            text
        }
        _ => line.into_bytes(),
    }
}

fn ask_on(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    String::from_utf8(ask_words(connection, &words)).unwrap()
}

fn wait_until<T: Debug + PartialEq>(expected: T, value: impl Fn() -> T) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while Instant::now() < deadline {
        if value() == expected {
            return;
        }
        sleep(PAUSE);
    }
    assert_eq!(value(), expected);
}

fn stays<T: Debug + PartialEq>(expected: T, value: impl Fn() -> T) {
    let end = Instant::now() + TIME_TO_RELEASE;
    while Instant::now() < end {
        assert_eq!(value(), expected);
        sleep(PAUSE);
    }
}

impl Member {
    fn ask(&self, line: &str) -> String {
        ask_on(&mut self.server.connect(""), line)
    }

    fn check(&self, line: &str, reply: &str) {
        assert_eq!(self.ask(line), reply, "{line}");
    }

    fn info(&self, name: &str) -> String {
        let text = self.ask("CLUSTER INFO");
        let mut fields = text.lines().filter_map(|line| line.split_once(':'));
        let field = fields.find(|(field, _)| *field == name);
        field.unwrap_or_else(|| panic!("no {name}")).1.to_string()
    }

    fn moved(&self, slot: &str) -> String {
        format!("-MOVED {slot} 127.0.0.1:{}", self.server.port())
    }

    fn meet(&self, other: &Member) {
        let (port, cluster_port) = (other.server.port(), other.cluster_port);
        self.check(
            &format!("CLUSTER MEET 127.0.0.1 {port} {cluster_port}"),
            "+OK",
        );
    }

    fn set_slot(&self, slot: &str, action: &str, other: &Member) {
        let line = format!("CLUSTER SETSLOT {slot} {action} {}", other.id);
        self.check(&line, "+OK");
    }

    fn slots(&self, other: &Member) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(&other.id));
        let words: Vec<_> = line.unwrap_or("").split(' ').skip(8).collect();
        words.join(" ")
    }
}

fn create() -> [Member; 3] {
    let members = [(); 3].map(|()| start_member());
    for (number, (member, slots)) in members.iter().zip(THIRDS).enumerate() {
        let line = format!("CLUSTER ADDSLOTSRANGE {}", slots.replace('-', " "));
        member.check(&line, "+OK");
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    for member in &members[1..] {
        member.meet(&members[0]);
    }
    for member in &members {
        wait_until(THIRDS.map(str::to_string), || {
            [0, 1, 2].map(|number| member.slots(&members[number]))
        });
        wait_until("ok".to_string(), || member.info("cluster_state"));
    }
    members
}

fn open_slot(slot: &str, source: &Member, target: &Member) {
    target.set_slot(slot, "IMPORTING", source);
    source.set_slot(slot, "MIGRATING", target);
}

fn wait_for(member: &Member, key: &str) -> Connection {
    let mut connection = member.server.connect("");
    connection.send(&request(&[b"BLPOP", key.as_bytes(), b"0"]));
    connection.expect_nothing_more();
    connection
}

fn give_to(slot: &str, members: &[Member; 3], owner: &Member) {
    for member in members {
        member.set_slot(slot, "NODE", owner);
    }
}

#[test]
fn waiting_clients_are_sent_to_the_new_owner_of_a_slot() {
    let members = &create();
    let [first, _, third] = members;
    let mut leaving = [wait_for(third, "foo"), wait_for(third, "{foo}2")];
    let mut staying = wait_for(third, "a");
    open_slot(FOO, third, first);
    give_to(FOO, members, first);
    for connection in &mut leaving {
        assert_eq!(receive_line(connection), first.moved(FOO));
        assert_eq!(ask_on(connection, "PING"), "+PONG");
    }
    third.check("RPUSH a value", ":1");
    staying.expect_reply(b"*2\r\n$1\r\na\r\n$5\r\nvalue\r\n");
    first.check("RPUSH foo value", ":1");
    first.check("LLEN foo", ":1");
}

#[test]
fn waiting_clients_are_told_that_nobody_serves_a_slot() {
    let [_, _, third] = &create();
    let mut connection = wait_for(third, "foo");
    third.check(&format!("CLUSTER DELSLOTS {FOO}"), "+OK");
    assert_eq!(receive_line(&mut connection), NOT_SERVED);
    assert_eq!(ask_on(&mut connection, "PING"), "+PONG");
}

#[test]
fn forgetting_the_other_server_closes_an_open_slot() {
    let [first, second, third] = &create();
    third.check("SET {foo}1 value", "+OK");
    open_slot(FOO, third, first);
    third.set_slot("11000", "MIGRATING", second);
    third.check(&format!("CLUSTER FORGET {}", first.id), "+OK");
    let still_open = format!("{} [11000->-{}]", THIRDS[2], second.id);
    assert_eq!(third.slots(third), still_open);
    third.check("GET {foo}1", "value");
    third.check("GET {foo}2", "$-1");
    first.check(&format!("CLUSTER FORGET {}", third.id), "+OK");
    assert_eq!(first.slots(first), THIRDS[0]);
    let mut connection = first.server.connect("");
    assert_eq!(ask_on(&mut connection, "ASKING"), "+OK");
    assert_eq!(ask_on(&mut connection, "GET {foo}1"), NOT_SERVED);
    second.check("GET {foo}1", &third.moved(FOO));
}

#[test]
fn a_slot_taken_away_does_not_come_back_and_can_be_given() {
    let members = &create();
    let [first, second, third] = members;
    third.check(&format!("CLUSTER DELSLOTS {FOO}"), "+OK");
    stays((WITHOUT_FOO.to_string(), NOT_SERVED.to_string()), || {
        (third.slots(third), third.ask("GET foo"))
    });
    give_to(FOO, members, first);
    for member in members {
        wait_until("0-5460 12182".to_string(), || member.slots(first));
        wait_until(WITHOUT_FOO.to_string(), || member.slots(third));
    }
    first.check("SET foo value", "+OK");
    second.check("GET foo", &first.moved(FOO));
    third.check("GET foo", &first.moved(FOO));
}

#[test]
fn slots_flushed_by_their_owner_do_not_come_back_and_can_be_given() {
    let members = &create();
    let [first, second, third] = members;
    third.check("CLUSTER FLUSHSLOTS", "+OK");
    stays((String::new(), NOT_SERVED.to_string()), || {
        (third.slots(third), third.ask("GET foo"))
    });
    give_to(FOO, members, second);
    for member in members {
        wait_until("5461-10922 12182".to_string(), || member.slots(second));
    }
    second.check("SET foo value", "+OK");
    first.check("GET foo", &second.moved(FOO));
    third.check("GET foo", &second.moved(FOO));
}
