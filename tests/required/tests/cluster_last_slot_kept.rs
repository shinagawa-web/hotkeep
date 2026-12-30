use std::fmt::Debug;
use std::sync::Mutex;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const NODE_TIMEOUT: &str = "1000";
const FOO: &str = "12182";
const SLOTS: [&str; 2] = ["0-12181", FOO];

struct Member {
    server: OwnServer,
    cluster_port: u16,
    id: String,
    kept: Mutex<Option<Connection>>,
}

fn start_member(joins_takers: &str) -> Member {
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
        joins_takers,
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

fn start_members<const COUNT: usize>(joins_takers: &str) -> [Member; COUNT] {
    scope(|scope| {
        [(); COUNT]
            .map(|()| scope.spawn(move || start_member(joins_takers)))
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

    fn wait_until_linked(&self) {
        wait_until(true, || {
            let text = self.ask("INFO replication");
            text.contains("role:slave") && text.contains("master_link_status:up")
        });
    }

    fn followed(&self) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.contains("myself"));
        line.unwrap().split(' ').nth(3).unwrap().to_string()
    }

    fn slots(&self, other: &Member) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(&other.id));
        let words: Vec<_> = line.unwrap_or("").split(' ').skip(8).collect();
        words.join(" ")
    }
}

fn create(joins_takers: &str) -> [Member; 3] {
    let members = start_members::<3>(joins_takers);
    for (number, member) in members.iter().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    for (member, slots) in members.iter().zip(SLOTS) {
        let (first, last) = slots.split_once('-').unwrap_or((slots, slots));
        let line = format!("CLUSTER ADDSLOTSRANGE {first} {last}");
        member.check(&line, "+OK");
    }
    for member in &members[1..] {
        member.meet(&members[0]);
    }
    for member in &members {
        wait_until([SLOTS[0], SLOTS[1], ""].map(str::to_string), || {
            [0, 1, 2].map(|number| member.slots(&members[number]))
        });
        wait_until("ok".to_string(), || member.info("cluster_state"));
        wait_until(3, || member.ask("CLUSTER NODES").lines().count());
    }
    members
}

fn take_slot(slot: &str, owner: &Member, taker: &Member) {
    taker.set_slot(slot, "IMPORTING", owner);
    taker.set_slot(slot, "NODE", taker);
    wait_until(true, || owner.owner_of(slot) == taker.id);
}

fn make_replica(replica: &Member, primary: &Member) {
    let line = format!("CLUSTER REPLICATE {}", primary.id);
    wait_until("+OK".to_string(), || replica.ask(&line));
    replica.wait_until_linked();
}

#[test]
fn servers_stay_as_they_are_without_the_setting() {
    let [first, second, third] = &create("no");
    second.check("SET foo value", "+OK");
    make_replica(third, second);
    take_slot(FOO, second, first);
    wait_until(0, || second.count());
    wait_until(0, || third.count());
    assert_eq!(second.followed(), "-");
    assert_eq!(third.followed(), second.id);
}

#[test]
fn a_primary_that_never_had_a_slot_stays_one() {
    let [first, second, third] = &create("yes");
    take_slot(FOO, second, first);
    wait_until(true, || third.owner_of(FOO) == first.id);
    assert_eq!(third.followed(), "-");
}

#[test]
fn a_primary_that_deleted_its_last_slot_stays_one() {
    let [first, second, _] = &create("yes");
    second.check("SET foo value", "+OK");
    second.check(&format!("CLUSTER DELSLOTS {FOO}"), "+OK");
    first.set_slot(FOO, "NODE", first);
    wait_until(true, || second.owner_of(FOO) == first.id);
    assert_eq!(second.followed(), "-");
    second.check("DBSIZE", ":1");
}

#[test]
fn a_primary_follows_an_empty_server_that_takes_its_last_slot() {
    let [_, second, third] = &create("yes");
    second.check("SET foo value", "+OK");
    take_slot(FOO, second, third);
    wait_until(third.id.clone(), || second.followed());
    second.wait_until_linked();
    wait_until(0, || second.count());
}
