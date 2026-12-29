use std::fmt::Debug;
use std::net::{Ipv4Addr, TcpListener};
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};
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
const DOWN_WITHOUT_SLOT: &str = "-CLUSTERDOWN Hash slot not served";
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];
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

    fn write_to(&self, replicas: usize, key: &str, value: &str) {
        let mut connection = self.server.connect("");
        let line = format!("SET {key} {value}");
        let wait = format!("WAIT {replicas} 5000");
        check_on(
            &mut connection,
            &[(&line, "+OK"), (&wait, &format!(":{replicas}"))],
        );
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

    fn wait_for_link(&self) {
        wait_until(true, || {
            self.ask("INFO replication")
                .contains("master_link_status:up")
        });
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

fn create<const COUNT: usize>(slots: &[&str], followed: &[usize]) -> [Member; COUNT] {
    let members = join(slots);
    let (primaries, replicas) = members.split_at(slots.len());
    let mut lines: Vec<_> = primaries
        .iter()
        .zip(slots)
        .map(|(primary, slots)| primary.with_slots(slots))
        .collect();
    for (replica, number) in replicas.iter().zip(followed) {
        replica.replicate(&primaries[*number]);
        lines.push(replica.replica_of(&primaries[*number]));
    }
    wait_until_agreed(&members.each_ref(), lines);
    for replica in replicas {
        replica.wait_for_link();
    }
    members
}

fn with_two_replicas() -> [Member; 5] {
    create(&THIRDS, &[0, 0])
}

fn after_failover([new, second, third, other, old]: [&Member; 5]) -> Vec<String> {
    vec![
        new.with_slots(THIRDS[0]),
        second.with_slots(THIRDS[1]),
        third.with_slots(THIRDS[2]),
        other.replica_of(new),
        old.replica_of(new),
    ]
}

fn wait_for_one_primary(replicas: [&Member; 2]) -> [&Member; 2] {
    wait_until(1, || replicas.iter().filter(|one| one.is_primary()).count());
    let [first, second] = replicas;
    if first.is_primary() {
        [first, second]
    } else {
        [second, first]
    }
}

fn check_replicas(asked: &Member, primary: &Member, replicas: &[&Member]) {
    let mut expected: Vec<_> = replicas.iter().map(|one| one.replica_of(primary)).collect();
    expected.sort();
    for name in ["REPLICAS", "SLAVES"] {
        let reply = asked.ask(&format!("CLUSTER {name} {}", primary.id));
        let words: Vec<_> = reply.split(' ').collect();
        assert_eq!(words[0], format!("*{}", replicas.len()), "{reply}");
        let mut lines: Vec<_> = words[1..]
            .chunks(8)
            .map(|words| words[..4].join(" ").replace("myself,", ""))
            .collect();
        lines.sort();
        assert_eq!(lines, expected, "{reply}");
    }
}

fn check_shard(members: &[Member; 5], shard: [&Member; 3], id: &str) {
    let [primary, one, two] = shard;
    for member in shard {
        member.check("CLUSTER MYSHARDID", id);
    }
    let replicas = [one, two];
    let mut nodes: Vec<_> = replicas.map(|one| one.in_shards("replica")).into();
    nodes.push(primary.in_shards("master"));
    nodes.sort();
    let in_shards = format!("*2 :0 :5460 {}", nodes.join(" "));
    let in_slots = [[one, two], [two, one]].map(|[one, two]| {
        let nodes = [primary, one, two].map(Member::in_slots);
        format!("*5 :0 :5460 {}", nodes.join(" "))
    });
    for asked in members {
        wait_until(true, || asked.shards().contains(&in_shards));
        wait_until(true, || {
            let slots = asked.ask("CLUSTER SLOTS");
            in_slots.iter().any(|text| slots.contains(text))
        });
        check_replicas(asked, primary, &replicas);
    }
}

#[test]
fn one_of_two_replicas_takes_over_and_the_other_follows_it() {
    let members = with_two_replicas();
    let [old, second, third, one, two] = &members;
    old.write_to(2, "b", "value");
    old.server.kill();
    let [new, other] = wait_for_one_primary([one, two]);
    for member in [second, third, other] {
        member.wait_for("GET b", &new.moved("3300"));
    }
    new.wait_for("GET b", "value");
    new.wait_for("SET b other", "+OK");
    other.wait_to_read_here("b", "other");
    assert!(!other.is_primary());
    old.server.start_again();
    let lines = after_failover([new, second, third, other, old]);
    wait_until_agreed(&members.each_ref(), lines);
    assert!(new.is_primary());
    for replica in [old, other] {
        replica.wait_for_link();
        replica.wait_to_read_here("b", "other");
        replica.check("SET b value", &new.moved("3300"));
    }
    new.write_to(2, "b", "last");
    for replica in [old, other] {
        assert_eq!(replica.read_here("b"), "last");
    }
}

#[test]
fn a_replica_that_missed_writes_follows_the_one_that_has_them() {
    let members = with_two_replicas();
    let [old, second, third, new, behind] = &members;
    old.write_to(2, "b", "old");
    behind.server.pause();
    old.write_to(1, "b", "new");
    old.write_to(1, "{b}more", "value");
    old.server.kill();
    for member in [second, third] {
        member.wait_for("GET b", &new.moved("3300"));
    }
    new.wait_for("GET b", "new");
    new.check("GET {b}more", "value");
    behind.server.go_on();
    behind.wait_to_read_here("{b}more", "value");
    behind.wait_to_read_here("b", "new");
    old.server.start_again();
    let lines = after_failover([new, second, third, behind, old]);
    wait_until_agreed(&members.each_ref(), lines);
    old.wait_to_read_here("{b}more", "value");
    new.check("GET b", "new");
}

#[test]
fn all_servers_show_both_replicas_and_the_same_shard_after_a_failover() {
    let members = with_two_replicas();
    let [old, second, third, new, other] = &members;
    let shard = old.ask("CLUSTER MYSHARDID");
    let elsewhere = [second, third].map(|member| member.ask("CLUSTER MYSHARDID"));
    assert_eq!(shard.len(), 40);
    assert!(!elsewhere.contains(&shard));
    assert_ne!(elsewhere[0], elsewhere[1]);
    old.write_to(2, "b", "value");
    check_shard(&members, [old, new, other], &shard);
    new.check("CLUSTER FAILOVER", "+OK");
    let lines = after_failover([new, second, third, other, old]);
    wait_until_agreed(&members.each_ref(), lines);
    for replica in [old, other] {
        replica.wait_for_link();
    }
    new.write_to(2, "b", "other");
    check_shard(&members, [new, old, other], &shard);
    for (member, id) in [second, third].iter().zip(&elsewhere) {
        member.check("CLUSTER MYSHARDID", id);
        for asked in &members {
            check_replicas(asked, member, &[]);
        }
    }
}

#[test]
fn a_primary_without_slots_is_followed_and_wrong_ones_are_refused() {
    let [first, second, empty, replica, other] = &join(&["0-10922", THIRDS[2]]);
    let to = |member: &Member| format!("CLUSTER REPLICATE {}", member.id);
    let unknown = format!("-ERR Unknown node {UNKNOWN}");
    let itself = "-ERR Can't replicate myself";
    let of_replica = "-ERR I can only replicate a master, not a replica.";
    let not_empty = "-ERR To set a master the node must be empty and without assigned slots.";
    first.wait_for("SET b value", "+OK");
    for follower in [replica, other] {
        follower.check(&to(empty), "+OK");
    }
    let mut lines = vec![
        first.with_slots("0-10922"),
        second.with_slots(THIRDS[2]),
        empty.with_slots(""),
        replica.replica_of(empty),
        other.replica_of(empty),
    ];
    wait_until_agreed(&[first, second, empty, replica, other], lines.clone());
    check_replicas(first, empty, &[replica, other]);
    for follower in [replica, other] {
        follower.check_all(&[
            (&to(follower), itself),
            (&format!("CLUSTER REPLICATE {UNKNOWN}"), &unknown),
        ]);
    }
    replica.check(&to(other), of_replica);
    second.check_all(&[
        (&to(second), itself),
        (&to(first), not_empty),
        (&to(empty), not_empty),
        (&format!("CLUSTER REPLICATE {UNKNOWN}"), &unknown),
    ]);
    first.check_all(&[
        ("CLUSTER DELSLOTSRANGE 0 10922", "+OK"),
        ("DBSIZE", ":1"),
        (&to(second), not_empty),
    ]);
    first.check("CLUSTER ADDSLOTSRANGE 0 10922", "+OK");
    other.check(&to(first), "+OK");
    other.wait_to_read_here("b", "value");
    lines[4] = other.replica_of(first);
    wait_until_agreed(&[first, second, empty, replica, other], lines);
}

#[test]
fn replicas_are_listed_only_for_a_known_primary() {
    let members = with_two_replicas();
    let [first, second, third, one, two] = &members;
    let unknown = format!("-ERR Unknown node {UNKNOWN}");
    for asked in &members {
        check_replicas(asked, first, &[one, two]);
        for name in ["REPLICAS", "SLAVES"] {
            let of = |id: &str| format!("CLUSTER {name} {id}");
            asked.check_all(&[
                (&of(&second.id), "*0"),
                (&of(&third.id), "*0"),
                (&of(&one.id), "-ERR The specified node is not a master"),
                (&of(&two.id), "-ERR The specified node is not a master"),
                (&of(UNKNOWN), &unknown),
            ]);
        }
    }
}

#[test]
fn failure_reports_are_counted_while_servers_are_dead() {
    let quarters = ["0-4095", "4096-8191", "8192-12287", "12288-16383"];
    let members = join::<4>(&quarters);
    let [first, second, third, fourth] = &members;
    let lines = members.iter().zip(quarters);
    let lines = lines.map(|(member, slots)| member.with_slots(slots));
    wait_until_agreed(&members.each_ref(), lines.collect());
    let count = |member: &Member| format!("CLUSTER COUNT-FAILURE-REPORTS {}", member.id);
    let unknown = format!("-ERR Unknown node {UNKNOWN}");
    for asked in &members {
        for member in &members {
            asked.wait_for(&count(member), ":0");
        }
        let line = format!("CLUSTER COUNT-FAILURE-REPORTS {UNKNOWN}");
        asked.check(&line, &unknown);
    }
    let dead = [third, fourth];
    for member in dead {
        member.server.kill();
    }
    for asked in [first, second] {
        for member in dead {
            asked.wait_for(&count(member), ":1");
        }
        for living in [first, second] {
            asked.wait_for(&count(living), ":0");
        }
    }
    for member in dead {
        member.server.start_again();
    }
    for asked in &members {
        for member in &members {
            asked.wait_for(&count(member), ":0");
        }
    }
}

#[test]
fn a_forgotten_replica_is_empty_after_a_reset_and_can_join_again() {
    let [first, second, kept, mut left] = create::<4>(&["0-10922", THIRDS[2]], &[0, 0]);
    first.write_to(2, "b", "value");
    let forget = |member: &Member| format!("CLUSTER FORGET {}", member.id);
    let itself = "-ERR I tried hard but I can't forget myself...";
    left.check_all(&[
        (&forget(&left), itself),
        (&forget(&first), "-ERR Can't forget my master!"),
        (
            &format!("CLUSTER FORGET {UNKNOWN}"),
            &format!("-ERR Unknown node {UNKNOWN}"),
        ),
    ]);
    for member in [&first, &second, &kept] {
        member.check(&forget(&left), "+OK");
    }
    let mut lines = vec![
        first.with_slots("0-10922"),
        second.with_slots(THIRDS[2]),
        kept.replica_of(&first),
    ];
    wait_until_agreed(&[&first, &second, &kept], lines.clone());
    check_replicas(&first, &first, &[&kept]);
    first.check(
        "CLUSTER RESET",
        "-ERR CLUSTER RESET can't be called with master nodes containing keys",
    );
    let shard = left.ask("CLUSTER MYSHARDID");
    left.check("CLUSTER RESET", "+OK");
    left.check("CLUSTER MYID", &left.id);
    assert_ne!(left.ask("CLUSTER MYSHARDID"), shard);
    assert!(left.is_primary());
    left.check("DBSIZE", ":0");
    left.check("GET b", DOWN_WITHOUT_SLOT);
    left.check("CLUSTER RESET HARD", "+OK");
    let old_id = left.id.clone();
    left.id = left.ask("CLUSTER MYID");
    assert_ne!(left.id, old_id);
    assert_eq!(left.knows(), [left.with_slots("")]);
    left.meet(&first);
    lines.push(left.with_slots(""));
    wait_until_agreed(&[&first, &second, &kept, &left], lines.clone());
    left.replicate(&first);
    lines[3] = left.replica_of(&first);
    wait_until_agreed(&[&first, &second, &kept, &left], lines);
    left.wait_to_read_here("b", "value");
}

#[test]
fn a_replica_started_again_gets_what_the_other_has() {
    let members = with_two_replicas();
    let [first, second, third, stopped, other] = &members;
    first.write_to(2, "b", "old");
    stopped.server.kill();
    first.write_to(1, "b", "new");
    assert_eq!(other.read_here("b"), "new");
    stopped.server.start_again();
    stopped.check("CLUSTER MYID", &stopped.id);
    assert!(!stopped.is_primary());
    stopped.wait_to_read_here("b", "new");
    let lines = after_failover([first, second, third, stopped, other]);
    wait_until_agreed(&members.each_ref(), lines);
    first.write_to(2, "b", "last");
    for replica in [stopped, other] {
        assert_eq!(replica.read_here("b"), "last");
    }
}

#[test]
fn the_last_of_three_primaries_serves_again_when_the_others_are_back() {
    let members = join::<3>(&THIRDS);
    let [first, second, third] = &members;
    third.wait_for("SET foo value", "+OK");
    first.server.kill();
    second.server.kill();
    third.wait_for("GET foo", DOWN);
    third.wait_for("SET foo other", DOWN);
    third.check("GET b", DOWN);
    first.server.start_again();
    second.server.start_again();
    let lines = members.iter().zip(THIRDS);
    let lines = lines.map(|(member, slots)| member.with_slots(slots));
    wait_until_agreed(&members.each_ref(), lines.collect());
    third.check("GET foo", "value");
    third.check("SET foo other", "+OK");
    third.check("GET b", &first.moved("3300"));
    first.check("SET b value", "+OK");
}
