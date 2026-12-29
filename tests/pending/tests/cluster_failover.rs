use std::fmt::Debug;
use std::net::{Ipv4Addr, TcpListener};
use std::process;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);
const NODE_TIMEOUT: Duration = Duration::from_millis(700);
const FIRST_CLUSTER_PORT: u32 = 12_000;
const CLUSTER_PORTS: u32 = 20_000;
const UNKNOWN: &str = "0123456789012345678901234567890123456789";
const DOWN: &str = "-CLUSTERDOWN The cluster is down";
const ALL: &str = "0-16383";
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];
const KEYS: [&str; 3] = ["b", "c", "foo"];
const FOO: &str = "12182";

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
        &NODE_TIMEOUT.as_millis().to_string(),
        "--cluster-port",
        &cluster_port.to_string(),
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

fn receive(connection: &mut Connection) -> String {
    let line = receive_line(connection);
    let (kind, rest) = line.split_at(1);
    match (kind, rest.parse::<usize>()) {
        ("$", Ok(length)) => {
            let mut text = connection.receive_exactly(length + 2);
            text.truncate(length);
            String::from_utf8(text).unwrap()
        }
        ("*", Ok(count)) => {
            let mut parts = vec![line];
            parts.extend((0..count).map(|_| receive(connection)));
            parts.join(" ")
        }
        _ => line,
    }
}

fn ask_on(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

fn check_on(connection: &mut Connection, steps: &[(&str, &str)]) {
    for (line, reply) in steps {
        assert_eq!(ask_on(connection, line), *reply, "{line}");
    }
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
        ask_on(&mut self.server.connect(""), line)
    }

    fn check(&self, line: &str, reply: &str) {
        assert_eq!(self.ask(line), reply, "{line}");
    }

    fn check_all(&self, steps: &[(&str, &str)]) {
        for (line, reply) in steps {
            self.check(line, reply);
        }
    }

    fn wait_for(&self, line: &str, reply: &str) {
        wait_until(reply.to_string(), || self.ask(line));
    }

    fn read_here(&self, key: &str) -> String {
        let mut connection = self.server.connect("");
        check_on(&mut connection, &[("READONLY", "+OK")]);
        ask_on(&mut connection, &format!("GET {key}"))
    }

    fn wait_to_read_here(&self, key: &str, value: &str) {
        wait_until(value.to_string(), || self.read_here(key));
    }

    fn write_to_both(&self, key: &str, value: &str) {
        let mut connection = self.server.connect("");
        let line = format!("SET {key} {value}");
        check_on(&mut connection, &[(&line, "+OK"), ("WAIT 1 5000", ":1")]);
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

    fn replicate(&self, primary: &Member) {
        self.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    }

    fn is_primary(&self) -> bool {
        self.ask("ROLE").starts_with("*3 master ")
    }

    fn with_flags(&self, flags: &str, primary: &str, slots: &str) -> String {
        let (port, cluster_port) = (self.server.port(), self.cluster_port);
        let line = format!(
            "{} 127.0.0.1:{port}@{cluster_port} {flags} {primary} {slots}",
            self.id
        );
        line.trim_end().to_string()
    }

    fn with_slots(&self, slots: &str) -> String {
        self.with_flags("master", "-", slots)
    }

    fn replica_of(&self, primary: &Member) -> String {
        self.with_flags("slave", &primary.id, "")
    }

    fn failed(&self, slots: &str) -> String {
        self.with_flags("master,fail", "-", slots)
    }

    fn knows(&self) -> Vec<String> {
        let mut known: Vec<_> = self
            .ask("CLUSTER NODES")
            .lines()
            .map(|line| {
                let words: Vec<_> = line.split(' ').collect();
                let flags = words[2].trim_start_matches("myself,");
                let start = [words[0], words[1], flags, words[3]];
                [&start, &words[8..]].concat().join(" ")
            })
            .collect();
        known.sort();
        known
    }

    fn shards(&self) -> Vec<String> {
        let text = self.ask("CLUSTER SHARDS");
        let mut shards: Vec<_> = text
            .split("*6 slots ")
            .skip(1)
            .map(|shard| {
                let (slots, nodes) = shard.split_once(" nodes ").unwrap();
                let mut nodes: Vec<_> = nodes
                    .split("*14 ")
                    .skip(1)
                    .map(|node| {
                        let words: Vec<_> = node.split(' ').collect();
                        let offset = words.iter().position(|word| *word == "replication-offset");
                        let offset = offset.unwrap();
                        [&words[..offset], &words[offset + 2..14]]
                            .concat()
                            .join(" ")
                    })
                    .collect();
                nodes.sort();
                format!("{slots} {}", nodes.join(" "))
            })
            .collect();
        shards.sort();
        shards
    }

    fn in_shards(&self, role: &str) -> String {
        format!(
            "id {} port :{} ip 127.0.0.1 endpoint 127.0.0.1 role {role} health online",
            self.id,
            self.server.port()
        )
    }

    fn in_slots(&self) -> String {
        format!("*4 127.0.0.1 :{} {} *0", self.server.port(), self.id)
    }
}

fn wait_until_known(asked: &[&Member], mut lines: Vec<String>) {
    lines.sort();
    for member in asked {
        wait_until(lines.clone(), || member.knows());
    }
}

fn wait_until_agreed(asked: &[&Member], lines: Vec<String>) {
    wait_until_known(asked, lines);
    for member in asked {
        wait_until(true, || {
            member.ask("CLUSTER INFO").contains("cluster_state:ok")
        });
    }
}

fn start_members<const COUNT: usize>() -> [Member; COUNT] {
    scope(|scope| {
        [(); COUNT]
            .map(|()| scope.spawn(start_member))
            .map(|start| start.join().unwrap())
    })
}

fn join<const COUNT: usize>(slots: &[&str]) -> [Member; COUNT] {
    let members = start_members();
    for (number, member) in members.iter().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
        if let Some(slots) = slots.get(number) {
            let line = format!("CLUSTER ADDSLOTSRANGE {}", slots.replace('-', " "));
            member.check(&line, "+OK");
        }
    }
    for member in &members[1..] {
        member.meet(&members[0]);
    }
    let lines = members.iter().enumerate();
    let lines = lines.map(|(number, member)| member.with_slots(slots.get(number).unwrap_or(&"")));
    wait_until_known(&members.each_ref(), lines.collect());
    members
}

fn create<const COUNT: usize>(slots: &[&str]) -> [Member; COUNT] {
    let members = join(slots);
    let (primaries, replicas) = members.split_at(slots.len());
    for (replica, primary) in replicas.iter().zip(primaries) {
        replica.replicate(primary);
    }
    let mut lines: Vec<_> = primaries
        .iter()
        .zip(slots)
        .map(|(primary, slots)| primary.with_slots(slots))
        .collect();
    let followers = replicas.iter().zip(primaries);
    lines.extend(followers.map(|(replica, primary)| replica.replica_of(primary)));
    wait_until_agreed(&members.each_ref(), lines);
    for replica in replicas {
        wait_until(true, || {
            replica
                .ask("INFO replication")
                .contains("master_link_status:up")
        });
    }
    members
}

fn write_until(first: &Member, members: &[&Member], done: &AtomicBool) -> usize {
    let mut connection = first.server.connect("writer: ");
    let mut written = 0;
    let mut left = 100;
    let deadline = Instant::now() + LONGEST_WAIT;
    while left > 0 {
        assert!(Instant::now() < deadline, "{written} numbers are written");
        let reply = ask_on(&mut connection, &format!("RPUSH {{foo}} {written}"));
        if let Some(address) = reply.strip_prefix(&format!("-MOVED {FOO} 127.0.0.1:")) {
            let port = address.parse().unwrap();
            let target = members.iter().find(|member| member.server.port() == port);
            connection = target.unwrap().server.connect("writer: ");
            continue;
        }
        written += 1;
        assert_eq!(reply, format!(":{written}"));
        if done.load(Ordering::Relaxed) {
            left -= 1;
        }
    }
    written
}

#[test]
fn a_replica_gets_the_data_of_its_primary() {
    let [first, second, replica] = &join(&["0-10922", THIRDS[2]]);
    second.wait_for("SET foo old", "+OK");
    replica.check("DBSIZE", ":0");
    replica.replicate(second);
    replica.wait_to_read_here("foo", "old");
    second.write_to_both("foo", "new");
    assert_eq!(replica.read_here("foo"), "new");
    first.wait_for("SET b value", "+OK");
    replica.replicate(first);
    replica.wait_to_read_here("b", "value");
    replica.check("DBSIZE", ":1");
    let lines = vec![
        first.with_slots("0-10922"),
        second.with_slots(THIRDS[2]),
        replica.replica_of(first),
    ];
    wait_until_agreed(&[first, second, replica], lines);
}

#[test]
fn all_servers_show_the_replicas() {
    let members = create::<6>(&THIRDS);
    let mut maps = Vec::new();
    let mut shards = Vec::new();
    for number in 0..3 {
        let [primary, replica] = [&members[number], &members[number + 3]];
        primary.write_to_both(KEYS[number], "value");
        let (first, last) = THIRDS[number].split_once('-').unwrap();
        let nodes = [primary.in_slots(), replica.in_slots()].join(" ");
        maps.push(format!("*4 :{first} :{last} {nodes}"));
        let mut nodes = [primary.in_shards("master"), replica.in_shards("replica")];
        nodes.sort();
        shards.push(format!("*2 :{first} :{last} {}", nodes.join(" ")));
    }
    shards.sort();
    for member in &members {
        member.wait_for("CLUSTER SLOTS", &format!("*3 {}", maps.join(" ")));
        wait_until(shards.clone(), || member.shards());
    }
    for number in 0..3 {
        let [primary, replica] = [&members[number], &members[number + 3]];
        for member in &members {
            for name in ["REPLICAS", "SLAVES"] {
                let list = member.ask(&format!("CLUSTER {name} {}", primary.id));
                assert!(list.starts_with(&format!("*1 {} ", replica.id)), "{list}");
                assert!(list.contains(&format!("slave {} ", primary.id)), "{list}");
            }
        }
    }
}

#[test]
fn wrong_primaries_are_refused() {
    let [first, second, replica, added] = &join(&["0-10922", THIRDS[2]]);
    let unknown = format!("-ERR Unknown node {UNKNOWN}");
    let itself = "-ERR Can't replicate myself";
    let not_empty = "-ERR To set a master the node must be empty and without assigned slots.";
    let of_replica = "-ERR I can only replicate a master, not a replica.";
    let not_primary = "-ERR The specified node is not a master";
    let to = |member: &Member| format!("CLUSTER REPLICATE {}", member.id);
    replica.replicate(first);
    replica.replicate(first);
    for member in [first, second, added] {
        wait_until(true, || member.knows().contains(&replica.replica_of(first)));
        member.check_all(&[
            (&to(member), itself),
            (&to(replica), of_replica),
            (&format!("CLUSTER REPLICAS {UNKNOWN}"), &unknown),
            (&format!("CLUSTER SLAVES {}", replica.id), not_primary),
            (&format!("CLUSTER REPLICAS {}", second.id), "*0"),
        ]);
    }
    first.check(&to(second), not_empty);
    added.check_all(&[
        (&format!("CLUSTER REPLICATE {UNKNOWN}"), &unknown),
        (
            "CLUSTER REPLICATE",
            "-ERR wrong number of arguments for 'cluster|replicate' command",
        ),
    ]);
    replica.check_all(&[
        (&to(replica), itself),
        (
            "CLUSTER ADDSLOTS 1",
            "-ERR Please use ADDSLOTS/DELSLOTS only with primaries.",
        ),
        (
            "CLUSTER SETSLOT 1 STABLE",
            "-ERR Please use SETSLOT only with masters.",
        ),
        (
            "REPLICAOF NO ONE",
            "-ERR REPLICAOF not allowed in cluster mode.",
        ),
    ]);
}

#[test]
fn a_replica_answers_reads_of_its_slots_after_readonly() {
    let [first, second, replica] = &create(&["0-10922", THIRDS[2]]);
    first.write_to_both("b", "value");
    let here = &first.moved("3300");
    let elsewhere = &second.moved(FOO);
    let mut connection = replica.server.connect("");
    check_on(
        &mut connection,
        &[
            ("GET b", here),
            ("SET b other", here),
            ("READONLY", "+OK"),
            ("GET b", "value"),
            ("MGET b {b}1", "*2 value $-1"),
            ("SET b other", here),
            ("GET foo", elsewhere),
            ("MULTI", "+OK"),
            ("GET b", "+QUEUED"),
            ("EXEC", "*1 value"),
            ("READWRITE", "+OK"),
            ("GET b", here),
        ],
    );
    replica.check("GET b", here);
}

#[test]
fn a_failover_by_hand_loses_no_acknowledged_write() {
    let members = create::<6>(&THIRDS);
    let [first, second, old, first_replica, second_replica, new] = &members;
    let done = AtomicBool::new(false);
    let written = scope(|scope| {
        let writer = scope.spawn(|| write_until(old, &[old, new], &done));
        old.wait_for("EXISTS {foo}", ":1");
        new.check("CLUSTER FAILOVER", "+OK");
        let lines = vec![
            first.with_slots(THIRDS[0]),
            second.with_slots(THIRDS[1]),
            new.with_slots(THIRDS[2]),
            first_replica.replica_of(first),
            second_replica.replica_of(second),
            old.replica_of(new),
        ];
        wait_until_agreed(&members.each_ref(), lines);
        done.store(true, Ordering::Relaxed);
        writer.join().unwrap()
    });
    let numbers: Vec<_> = (0..written).map(|number| number.to_string()).collect();
    let list = format!("*{written} {}", numbers.join(" "));
    new.check("LRANGE {foo} 0 -1", &list);
    old.check("RPUSH {foo} more", &new.moved(FOO));
    new.write_to_both("foo", "value");
    assert_eq!(old.read_here("foo"), "value");
}

#[test]
fn a_failover_is_refused_where_it_makes_no_sense() {
    let [first, replica] = &create(&[ALL]);
    let not_replica = "-ERR You should send CLUSTER FAILOVER to a replica";
    first.check_all(&[
        ("CLUSTER FAILOVER", not_replica),
        ("CLUSTER FAILOVER FORCE", not_replica),
        ("CLUSTER FAILOVER TAKEOVER", not_replica),
    ]);
    replica.check("CLUSTER FAILOVER OTHER", "-ERR syntax error");
    first.server.kill();
    replica.wait_for(
        "CLUSTER FAILOVER",
        "-ERR Master is down or failed, please use CLUSTER FAILOVER FORCE",
    );
    assert!(!replica.is_primary());
}

#[test]
fn a_forced_failover_does_not_need_the_old_primary() {
    let members = create::<4>(&THIRDS);
    let [old, second, third, new] = &members;
    old.write_to_both("b", "value");
    old.server.pause();
    new.check("CLUSTER FAILOVER FORCE", "+OK");
    wait_until(true, || new.is_primary());
    new.wait_for("GET b", "value");
    new.wait_for("SET b other", "+OK");
    old.server.go_on();
    let lines = vec![
        new.with_slots(THIRDS[0]),
        second.with_slots(THIRDS[1]),
        third.with_slots(THIRDS[2]),
        old.replica_of(new),
    ];
    wait_until_agreed(&members.each_ref(), lines);
    old.wait_to_read_here("b", "other");
}

#[test]
fn a_takeover_needs_no_votes() {
    let [old, new] = &create(&[ALL]);
    old.write_to_both("foo", "value");
    old.server.pause();
    new.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    assert!(new.is_primary());
    new.wait_for("SET foo other", "+OK");
    old.server.go_on();
    wait_until_agreed(&[old, new], vec![new.with_slots(ALL), old.replica_of(new)]);
    old.wait_to_read_here("foo", "other");
    old.check("GET foo", &new.moved(FOO));
}

#[test]
fn a_replica_takes_over_from_a_killed_primary() {
    let members = create::<6>(&THIRDS);
    let [old, second, third, new, second_replica, third_replica] = &members;
    for (primary, key) in members.iter().zip(KEYS) {
        primary.write_to_both(key, "value");
    }
    old.server.kill();
    let killed = Instant::now();
    let lines = |last| {
        vec![
            new.with_slots(THIRDS[0]),
            second.with_slots(THIRDS[1]),
            third.with_slots(THIRDS[2]),
            second_replica.replica_of(second),
            third_replica.replica_of(third),
            last,
        ]
    };
    let living = [new, second, third, second_replica, third_replica];
    wait_until_agreed(&living, lines(old.failed("")));
    assert!(killed.elapsed() < 6 * NODE_TIMEOUT);
    for (primary, key) in [new, second, third].iter().zip(KEYS) {
        primary.check(&format!("GET {key}"), "value");
    }
    second.check("GET b", &new.moved("3300"));
    new.check("SET b other", "+OK");
    old.server.start_again();
    wait_until_agreed(&members.each_ref(), lines(old.replica_of(new)));
    old.wait_to_read_here("b", "other");
    old.check("GET b", &new.moved("3300"));
}

#[test]
fn a_paused_primary_goes_on_as_a_replica() {
    let members = create::<4>(&THIRDS);
    let [old, second, third, new] = &members;
    old.write_to_both("b", "value");
    old.server.pause();
    let lines = |last| {
        vec![
            new.with_slots(THIRDS[0]),
            second.with_slots(THIRDS[1]),
            third.with_slots(THIRDS[2]),
            last,
        ]
    };
    wait_until_agreed(&[new, second, third], lines(old.failed("")));
    new.check_all(&[("GET b", "value"), ("SET b other", "+OK")]);
    old.server.go_on();
    wait_until_agreed(&members.each_ref(), lines(old.replica_of(new)));
    old.wait_to_read_here("b", "other");
    old.check("SET b value", &new.moved("3300"));
}

#[test]
fn nobody_is_elected_without_a_majority_of_primaries() {
    let [first, second, third, replica] = &create(&THIRDS);
    first.write_to_both("b", "value");
    first.server.kill();
    second.server.pause();
    let killed = Instant::now();
    for member in [third, replica] {
        member.wait_for("GET b", DOWN);
    }
    while killed.elapsed() < 3 * NODE_TIMEOUT {
        assert!(!replica.is_primary());
        sleep(PAUSE);
    }
    third.check("GET foo", DOWN);
    second.server.go_on();
    let lines = vec![
        replica.with_slots(THIRDS[0]),
        second.with_slots(THIRDS[1]),
        third.with_slots(THIRDS[2]),
        first.failed(""),
    ];
    wait_until_agreed(&[replica, second, third], lines);
    replica.check("GET b", "value");
}

#[test]
fn a_dead_primary_without_a_replica_takes_the_cluster_down() {
    let members = create::<5>(&THIRDS);
    let [first, second, third, first_replica, second_replica] = &members;
    first.write_to_both("b", "value");
    second.write_to_both("c", "value");
    let lines = |last| {
        vec![
            first.with_slots(THIRDS[0]),
            second.with_slots(THIRDS[1]),
            first_replica.replica_of(first),
            second_replica.replica_of(second),
            last,
        ]
    };
    third.server.kill();
    let living = [first, second, first_replica, second_replica];
    wait_until_known(&living, lines(third.failed(THIRDS[2])));
    for member in living {
        for key in KEYS {
            member.wait_for(&format!("GET {key}"), DOWN);
        }
    }
    third.server.start_again();
    wait_until_agreed(&members.each_ref(), lines(third.with_slots(THIRDS[2])));
    first.check("GET b", "value");
    second.check("GET c", "value");
    third.check("GET foo", "$-1");
}

#[test]
fn a_replica_started_again_follows_its_primary() {
    let [first, replica] = &create(&[ALL]);
    first.write_to_both("foo", "old");
    replica.server.kill();
    first.check("SET foo new", "+OK");
    replica.server.start_again();
    replica.check("CLUSTER MYID", &replica.id);
    replica.wait_to_read_here("foo", "new");
    let lines = vec![first.with_slots(ALL), replica.replica_of(first)];
    wait_until_agreed(&[first, replica], lines);
}
