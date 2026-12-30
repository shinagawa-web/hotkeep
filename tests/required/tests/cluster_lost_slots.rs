use std::fmt::Debug;
use std::sync::Mutex;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const NODE_TIMEOUT: &str = "1000";
const FOO: &str = "12182";
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];

struct Member {
    server: OwnServer,
    cluster_port: u16,
    id: String,
    kept: Mutex<Option<Connection>>,
}

fn start_member() -> Member {
    let cluster_port = free_port().unwrap();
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
        kept: Mutex::new(None),
    };
    member.id = member.ask("CLUSTER MYID");
    member
}

fn start_members<const COUNT: usize>() -> [Member; COUNT] {
    scope(|scope| {
        [(); COUNT]
            .map(|()| scope.spawn(start_member))
            .map(|start| start.join().unwrap())
    })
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

impl Member {
    fn ask(&self, line: &str) -> String {
        let mut kept = self.kept.lock().unwrap();
        ask_on(kept.get_or_insert_with(|| self.server.connect("")), line)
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

    fn owner_of(&self, slot: &str) -> String {
        let slot: usize = slot.parse().unwrap();
        let text = self.ask("CLUSTER NODES");
        let owns = |range: &str| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let ends = [first, last].map(|end| end.parse::<usize>());
            matches!(ends, [Ok(first), Ok(last)] if (first..=last).contains(&slot))
        };
        let line = text.lines().find(|line| line.split(' ').skip(8).any(owns));
        line.map_or(String::new(), |line| line[..40].to_string())
    }

    fn count(&self) -> usize {
        self.ask("DBSIZE")[1..].parse().unwrap()
    }

    fn set_many(&self, names: impl Iterator<Item = String>) {
        for name in names {
            self.check(&format!("SET {name} value"), "+OK");
        }
    }

    fn wait_until_linked(&self) {
        wait_until(true, || {
            let text = self.ask("INFO replication");
            text.contains("role:slave") && text.contains("master_link_status:up")
        });
    }

    fn start_again(&self) {
        *self.kept.lock().unwrap() = None;
        self.server.start_again();
    }

    fn slots(&self, other: &Member) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(&other.id));
        let words: Vec<_> = line.unwrap_or("").split(' ').skip(8).collect();
        words.join(" ")
    }
}

fn create() -> [Member; 3] {
    let members = start_members::<3>();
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

fn take_slot(slot: &str, owner: &Member, taker: &Member) {
    taker.set_slot(slot, "IMPORTING", owner);
    taker.set_slot(slot, "NODE", taker);
    wait_until(true, || owner.owner_of(slot) == taker.id);
}

fn add_replica(members: &[Member; 3], primary: &Member) -> Member {
    let replica = start_member();
    replica.meet(primary);
    let line = format!("CLUSTER REPLICATE {}", primary.id);
    wait_until("+OK".to_string(), || replica.ask(&line));
    replica.wait_until_linked();
    let role = format!("slave {}", primary.id);
    for member in members {
        wait_until(true, || {
            let text = member.ask("CLUSTER NODES");
            let line = text.lines().find(|line| line.starts_with(&replica.id));
            line.is_some_and(|line| line.contains(&role))
        });
    }
    replica
}

#[test]
fn keys_of_a_slot_that_another_primary_took_are_removed() {
    let members = &create();
    let [first, _, third] = members;
    let replica = &add_replica(members, third);
    third.set_many((0..1000).map(|number| format!("{{foo}}{number}")));
    third.check("RPUSH {foo}list value", ":1");
    third.check("SET a value", "+OK");
    wait_until(1002, || replica.count());
    take_slot(FOO, third, first);
    wait_until(1, || third.count());
    wait_until(1, || replica.count());
    third.check("GET a", "value");
    third.check("GET {foo}1", &first.moved(FOO));
    third.check(&format!("CLUSTER COUNTKEYSINSLOT {FOO}"), ":0");
}

#[test]
fn clients_that_watch_and_wait_notice_that_a_slot_was_taken() {
    let [first, _, third] = &create();
    third.check("SET foo value", "+OK");
    let mut watching = third.server.connect("");
    for line in ["WATCH foo", "MULTI"] {
        assert_eq!(ask_on(&mut watching, line), "+OK");
    }
    assert_eq!(ask_on(&mut watching, "SET a value"), "+QUEUED");
    let mut waiting = third.server.connect("");
    waiting.send(&request(&[b"BLPOP", b"{foo}list", b"0"]));
    wait_until(true, || {
        let text = third.ask("INFO clients");
        text.lines().any(|line| line == "blocked_clients:1")
    });
    take_slot(FOO, third, first);
    assert_eq!(receive_line(&mut waiting), first.moved(FOO));
    wait_until(0, || third.count());
    assert_eq!(ask_on(&mut watching, "EXEC"), "*-1");
}

#[test]
fn keys_left_in_a_slot_that_is_given_are_removed_when_it_is_taken() {
    let [first, _, third] = &create();
    third.check("SET foo value", "+OK");
    third.set_slot(FOO, "MIGRATING", first);
    take_slot(FOO, third, first);
    wait_until(0, || third.count());
}

#[test]
fn keys_of_slots_of_others_are_removed_when_a_server_starts() {
    let [first, _, third] = &create();
    third.check("SET foo value", "+OK");
    third.check("SET a value", "+OK");
    third.check(&format!("CLUSTER DELSLOTS {FOO}"), "+OK");
    first.set_slot(FOO, "NODE", first);
    wait_until(true, || third.owner_of(FOO) == first.id);
    third.check("DBSIZE", ":2");
    third.check("SAVE", "+OK");
    third.start_again();
    wait_until(1, || third.count());
    wait_until("value".to_string(), || third.ask("GET a"));
}

#[test]
fn a_primary_that_loses_its_last_slot_keeps_no_keys_of_it() {
    let [first, _, third] = &create();
    third.check("SET foo value", "+OK");
    third.check("CLUSTER DELSLOTSRANGE 10923 12181", "+OK");
    third.check("CLUSTER DELSLOTSRANGE 12183 16383", "+OK");
    take_slot(FOO, third, first);
    wait_until(0, || third.count());
}
