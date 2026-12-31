use std::fmt::Debug;
use std::sync::Mutex;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const NODE_TIMEOUT: &str = "1000";
const FOO: &str = "12182";
const BAR: &str = "5061";
const COUNT: usize = 600;
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];
const TIME_TO_RELEASE: Duration = Duration::from_millis(1600);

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

fn stays<T: Debug + PartialEq>(expected: T, value: impl Fn() -> T) {
    let end = Instant::now() + TIME_TO_RELEASE;
    while Instant::now() < end {
        assert_eq!(value(), expected);
        sleep(PAUSE);
    }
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

    fn count_in(&self, slot: &str) -> usize {
        let line = format!("CLUSTER COUNTKEYSINSLOT {slot}");
        self.ask(&line)[1..].parse().unwrap()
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

fn open(slot: &str, giver: &Member, taker: &Member) {
    taker.set_slot(slot, "IMPORTING", giver);
    giver.set_slot(slot, "MIGRATING", taker);
}

fn names(tag: &str) -> impl Iterator<Item = String> {
    (0..COUNT).map(move |number| format!("{{{tag}}}{number}"))
}

fn send(tag: &str, giver: &Member, taker: &Member) {
    let names = names(tag).collect::<Vec<_>>().join(" ");
    let port = taker.server.port();
    giver.check(
        &format!("MIGRATE 127.0.0.1 {port}  0 5000 KEYS {names}"),
        "+OK",
    );
}

fn finish(slot: &str, giver: &Member, taker: &Member, others: &[&Member]) {
    taker.set_slot(slot, "NODE", taker);
    giver.set_slot(slot, "NODE", taker);
    for member in others {
        wait_until(true, || member.owner_of(slot) == taker.id);
    }
}

fn is_primary(member: &Member) -> bool {
    member.ask("INFO replication").contains("role:master")
}

fn fail_over(old: &Member, new: &Member) {
    new.check("CLUSTER FAILOVER", "+OK");
    wait_until(true, || is_primary(new));
    wait_until(false, || is_primary(old));
    old.wait_until_linked();
}

#[test]
fn a_new_primary_removes_the_keys_of_a_move_that_was_given_up() {
    let members = &create();
    let [first, second, third] = members;
    let replica = &add_replica(members, second);
    third.set_many(names("foo"));
    first.set_many(names("bar"));
    open(FOO, third, second);
    open(BAR, first, second);
    send("foo", third, second);
    send("bar", first, second);
    wait_until(2 * COUNT, || replica.count());
    third.check(&format!("CLUSTER SETSLOT {FOO} STABLE"), "+OK");
    second.check(&format!("CLUSTER SETSLOT {FOO} STABLE"), "+OK");
    wait_until(false, || replica.ask("CLUSTER NODES").contains("[12182"));
    stays(COUNT, || second.count_in(FOO));
    fail_over(second, replica);
    for member in [replica, second] {
        wait_until(0, || member.count_in(FOO));
    }
    stays([COUNT; 2], || [replica, second].map(Member::count));
    finish(BAR, first, replica, &members.each_ref());
    stays([COUNT; 2], || [replica, second].map(Member::count));
}

#[test]
fn a_new_primary_removes_the_keys_of_a_slot_that_went_to_another() {
    let members = &create();
    let [first, second, third] = members;
    let replica = &add_replica(members, second);
    third.set_many(names("foo"));
    open(FOO, third, second);
    send("foo", third, second);
    wait_until(COUNT, || replica.count());
    third.check(&format!("CLUSTER SETSLOT {FOO} STABLE"), "+OK");
    open(FOO, third, first);
    finish(FOO, third, first, &[first, second, third, replica]);
    stays([COUNT; 2], || [replica, second].map(Member::count));
    fail_over(second, replica);
    for member in [replica, second] {
        wait_until(0, || member.count());
    }
}

#[test]
fn a_new_primary_removes_the_keys_of_a_slot_that_its_primary_lost() {
    let members = &create();
    let [first, second, third] = members;
    let replica = &add_replica(members, second);
    open(FOO, third, second);
    finish(FOO, third, second, &[first, second, third, replica]);
    second.set_many(names("foo"));
    wait_until(COUNT, || replica.count());
    second.server.kill();
    first.set_slot(FOO, "IMPORTING", second);
    first.set_slot(FOO, "NODE", first);
    wait_until(true, || replica.owner_of(FOO) == first.id);
    assert_eq!(replica.count(), COUNT);
    replica.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    wait_until(0, || replica.count());
}

#[test]
fn keys_of_an_open_move_stay_when_the_slot_goes_to_another_after_a_failover() {
    let members = &create();
    let [first, second, third] = members;
    let replica = &add_replica(members, second);
    third.set_many(names("foo"));
    open(FOO, third, second);
    send("foo", third, second);
    wait_until(COUNT, || replica.count());
    fail_over(second, replica);
    third.check(&format!("CLUSTER SETSLOT {FOO} STABLE"), "+OK");
    open(FOO, third, first);
    finish(FOO, third, first, &[first, second, third, replica]);
    stays([COUNT; 2], || [replica, second].map(Member::count));
}
