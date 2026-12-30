use std::fmt::Debug;
use std::sync::Mutex;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const NODE_TIMEOUT: &str = "1000";
const UNKNOWN: &str = "0123456789012345678901234567890123456789";
const FOO: &str = "12182";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served";
const DOWN: &str = "-CLUSTERDOWN The cluster is down";
const TRY_AGAIN: &str = "-TRYAGAIN Multiple keys request during rehashing of slot";
const BAD_SLOT: &str = "-ERR Invalid or out of range slot";
const HAS_KEYS: &str = "-ERR CLUSTER RESET can't be called with master nodes containing keys";
const THIRDS: [&str; 3] = ["0-5460", "5461-10922", "10923-16383"];

struct Member {
    server: OwnServer,
    cluster_port: u16,
    id: String,
    kept: Mutex<Option<Connection>>,
}

fn start_member(full_coverage: &str) -> Member {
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
        full_coverage,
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

fn start_members<const COUNT: usize>(full_coverage: &str) -> [Member; COUNT] {
    scope(|scope| {
        [(); COUNT]
            .map(|()| scope.spawn(|| start_member(full_coverage)))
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

    fn start_again(&self) {
        *self.kept.lock().unwrap() = None;
        self.server.start_again();
    }

    fn check(&self, line: &str, reply: &str) {
        assert_eq!(self.ask(line), reply, "{line}");
    }

    fn check_all(&self, steps: &[(&str, &str)]) {
        for (line, reply) in steps {
            self.check(line, reply);
        }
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

    fn ask_there(&self, slot: &str) -> String {
        format!("-ASK {slot} 127.0.0.1:{}", self.server.port())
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

    fn knows(&self) -> Vec<String> {
        let mut known: Vec<_> = self
            .ask("CLUSTER NODES")
            .lines()
            .map(|line| {
                let words: Vec<_> = line.split(' ').collect();
                let flags = words[2].trim_start_matches("myself,");
                let slots = words[8..].join(" ");
                format!("{} {} {flags} {slots}", words[0], words[1])
            })
            .collect();
        known.sort();
        known
    }

    fn flags(&self, other: &Member) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(&other.id));
        let flags = line.unwrap().split(' ').nth(2).unwrap();
        flags.trim_start_matches("myself,").to_string()
    }

    fn slots(&self, other: &Member) -> String {
        let text = self.ask("CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(&other.id));
        let words: Vec<_> = line.unwrap_or("").split(' ').skip(8).collect();
        words.join(" ")
    }
}

fn expected(members: &[(&Member, &str)]) -> Vec<String> {
    let mut lines: Vec<_> = members
        .iter()
        .map(|(member, slots)| {
            let (port, cluster_port) = (member.server.port(), member.cluster_port);
            format!(
                "{} 127.0.0.1:{port}@{cluster_port} master {slots}",
                member.id
            )
        })
        .collect();
    lines.sort();
    lines
}

fn wait_until_known(members: &[(&Member, &str)]) {
    let expected = expected(members);
    for (member, _) in members {
        wait_until(expected.clone(), || member.knows());
    }
}

fn wait_until_agreed(members: &[(&Member, &str)]) {
    wait_until_known(members);
    for (member, _) in members {
        wait_until("ok".to_string(), || member.info("cluster_state"));
    }
}

fn join(members: &[Member; 3]) {
    for (number, member) in members.iter().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    for member in &members[1..] {
        member.meet(&members[0]);
    }
}

fn with_thirds(members: &[Member; 3]) -> [(&Member, &str); 3] {
    let [first, second, third] = members;
    [(first, THIRDS[0]), (second, THIRDS[1]), (third, THIRDS[2])]
}

fn meet_with(full_coverage: &str) -> [Member; 3] {
    let members = start_members::<3>(full_coverage);
    for (member, slots) in with_thirds(&members) {
        let line = format!("CLUSTER ADDSLOTSRANGE {}", slots.replace('-', " "));
        member.check(&line, "+OK");
    }
    join(&members);
    wait_until_known(&with_thirds(&members));
    members
}

fn create_with(full_coverage: &str) -> [Member; 3] {
    let members = meet_with(full_coverage);
    wait_until_agreed(&with_thirds(&members));
    members
}

fn create() -> [Member; 3] {
    create_with("yes")
}

fn create_before_it_answers() -> [Member; 3] {
    meet_with("yes")
}

fn open_slot(slot: &str, source: &Member, target: &Member) {
    target.set_slot(slot, "IMPORTING", source);
    source.set_slot(slot, "MIGRATING", target);
}

#[test]
fn a_new_server_is_alone_and_has_no_slots() {
    let member = start_member("yes");
    let (port, cluster_port) = (member.server.port(), member.cluster_port);
    let line = format!(
        "{} :{port}@{cluster_port} myself,master - 0 0 0 connected\n",
        member.id
    );
    assert_eq!(member.id.len(), 40);
    member.check_all(&[
        ("CLUSTER NODES", &line),
        ("CLUSTER SLOTS", "*0"),
        ("GET foo", NOT_SERVED),
        ("SET foo value", NOT_SERVED),
        ("DBSIZE", ":0"),
        ("PING", "+PONG"),
    ]);
    assert!(member.ask("INFO").contains("\r\ncluster_enabled:1\r\n"));
    for (name, value) in [
        ("cluster_state", "fail"),
        ("cluster_slots_assigned", "0"),
        ("cluster_slots_ok", "0"),
        ("cluster_known_nodes", "1"),
        ("cluster_size", "0"),
        ("cluster_current_epoch", "0"),
        ("cluster_my_epoch", "0"),
    ] {
        assert_eq!(member.info(name), value, "{name}");
    }
}

#[test]
fn three_servers_with_lists_of_slots_become_a_cluster() {
    let members = start_members::<3>("yes");
    for (member, slots) in members.iter().zip([0..5461, 5461..10923, 10923..16384]) {
        let slots: Vec<_> = slots.map(|slot: u16| slot.to_string()).collect();
        let line = format!("CLUSTER ADDSLOTS {}", slots.join(" "));
        member.check(&line, "+OK");
    }
    join(&members);
    wait_until_agreed(&with_thirds(&members));
    let [first, second, third] = &members;
    wait_until(third.moved(FOO), || first.ask("SET foo value"));
    wait_until(third.moved(FOO), || second.ask("GET foo"));
    wait_until("+OK".to_string(), || third.ask("SET foo value"));
    third.check("GET foo", "value");
    for (number, member) in members.iter().enumerate() {
        assert_eq!(member.info("cluster_my_epoch"), (number + 1).to_string());
        wait_until("16384".to_string(), || member.info("cluster_slots_ok"));
        assert_eq!(member.info("cluster_known_nodes"), "3");
        assert_eq!(member.info("cluster_size"), "3");
        wait_until("3".to_string(), || member.info("cluster_current_epoch"));
    }
}

#[test]
fn servers_can_have_several_ranges_of_slots() {
    let members = start_members::<3>("yes");
    let [first, second, third] = &members;
    first.check("CLUSTER ADDSLOTSRANGE 0 99 200 299", "+OK");
    second.check("CLUSTER ADDSLOTSRANGE 100 199 300 300", "+OK");
    third.check("CLUSTER ADDSLOTSRANGE 301 16383", "+OK");
    join(&members);
    wait_until_known(&[
        (first, "0-99 200-299"),
        (second, "100-199 300"),
        (third, "301-16383"),
    ]);
}

#[test]
fn a_server_without_slots_joins() {
    let added = &start_member("yes");
    let [first, second, third] = &create();
    added.meet(first);
    wait_until_agreed(&[
        (first, THIRDS[0]),
        (second, THIRDS[1]),
        (third, THIRDS[2]),
        (added, ""),
    ]);
    added.check("GET foo", &third.moved(FOO));
    assert_eq!(added.info("cluster_known_nodes"), "4");
    assert_eq!(added.info("cluster_size"), "3");
}

#[test]
fn a_server_that_joins_takes_the_functions_of_another() {
    let [old, new] = start_members::<2>("yes");
    let dump = ask_words(&mut old.server.connect(""), &[b"FUNCTION", b"DUMP"]);
    new.check("FUNCTION LIST", "*0");
    let words: [&[u8]; 3] = [b"FUNCTION", b"RESTORE", &dump];
    let reply = ask_words(&mut new.server.connect(""), &words);
    assert_eq!(reply, b"+OK");
}

#[test]
fn an_open_slot_is_shown_until_it_is_stable() {
    let [first, second, third] = &create_before_it_answers();
    open_slot(FOO, third, first);
    let given = format!("{} [{FOO}->-{}]", THIRDS[2], first.id);
    let taken = format!("{} [{FOO}-<-{}]", THIRDS[0], third.id);
    assert_eq!(third.slots(third), given);
    assert_eq!(first.slots(first), taken);
    assert_eq!(first.slots(third), THIRDS[2]);
    assert_eq!(second.slots(third), THIRDS[2]);
    for (member, slots) in [(first, THIRDS[0]), (third, THIRDS[2])] {
        member.check(&format!("CLUSTER SETSLOT {FOO} STABLE"), "+OK");
        assert_eq!(member.slots(member), slots);
    }
}

#[test]
fn a_server_giving_a_slot_sends_clients_on_for_missing_keys() {
    let [first, _, third] = &create();
    third.check("SET {foo}1 value", "+OK");
    open_slot(FOO, third, first);
    let elsewhere = first.ask_there(FOO);
    third.check_all(&[
        ("GET {foo}1", "value"),
        ("GET {foo}2", &elsewhere),
        ("SET {foo}2 value", &elsewhere),
        ("MGET {foo}2 {foo}3", &elsewhere),
        ("MGET {foo}1 {foo}2", TRY_AGAIN),
        ("DEL {foo}1", ":1"),
        ("GET {foo}1", &elsewhere),
    ]);
}

#[test]
fn a_server_taking_a_slot_answers_only_after_asking() {
    let [first, _, third] = &create();
    open_slot(FOO, third, first);
    let mut connection = first.server.connect("");
    let elsewhere = third.moved(FOO);
    for (line, reply) in [
        ("GET {foo}1", elsewhere.as_str()),
        ("ASKING", "+OK"),
        ("SET {foo}1 value", "+OK"),
        ("GET {foo}1", &elsewhere),
        ("ASKING", "+OK"),
        ("GET {foo}1", "value"),
        ("ASKING", "+OK"),
        ("MGET {foo}1 {foo}2", TRY_AGAIN),
        ("ASKING", "+OK"),
        ("EXISTS {foo}1 {foo}1", ":2"),
        ("MGET {foo}1 {foo}2", &elsewhere),
    ] {
        assert_eq!(ask_on(&mut connection, line), reply, "{line}");
    }
}

#[test]
fn a_slot_moves_with_its_keys() {
    let [first, second, third] = &create();
    for key in ["{foo}1", "{foo}2"] {
        third.check(&format!("SET {key} {key}"), "+OK");
    }
    open_slot(FOO, third, first);
    let mut connection = third.server.connect("");
    assert_eq!(
        ask_on(&mut connection, "CONFIG GET cluster-databases"),
        "*2"
    );
    for part in ["$17", "cluster-databases", "$1", "1"] {
        assert_eq!(receive_line(&mut connection), part);
    }
    let list = format!("CLUSTER GETKEYSINSLOT {FOO} 10");
    assert_eq!(ask_on(&mut connection, &list), "*2");
    let mut keys = [(); 2].map(|()| {
        receive_line(&mut connection);
        receive_line(&mut connection)
    });
    keys.sort();
    assert_eq!(keys, ["{foo}1", "{foo}2"]);
    let give = format!("CLUSTER SETSLOT {FOO} NODE {}", first.id);
    let refusal = format!(
        "-ERR Can't assign hashslot {FOO} to a different node while I still hold keys for this hash slot."
    );
    third.check(&give, &refusal);
    let port = first.server.port().to_string();
    let migrate = [
        "MIGRATE",
        "127.0.0.1",
        &port,
        "",
        "0",
        "60000",
        "KEYS",
        &keys[0],
        &keys[1],
    ];
    let migrate = migrate.map(str::as_bytes);
    assert_eq!(ask_words(&mut connection, &migrate), b"+OK");
    assert_eq!(ask_words(&mut connection, &migrate), b"+NOKEY");
    assert_eq!(ask_on(&mut connection, &list), "*0");
    for member in [first, third, second] {
        member.set_slot(FOO, "NODE", first);
    }
    wait_until_agreed(&[
        (first, "0-5460 12182"),
        (second, THIRDS[1]),
        (third, "10923-12181 12183-16383"),
    ]);
    for key in keys {
        first.check(&format!("GET {key}"), &key);
        third.check(&format!("GET {key}"), &first.moved(FOO));
    }
    third.check("DBSIZE", ":0");
}

#[test]
fn servers_that_are_not_told_learn_the_new_owner() {
    let added = &start_member("yes");
    let [first, second, third] = &create();
    added.meet(first);
    let slots = [(first, THIRDS[0]), (second, THIRDS[1])];
    wait_until_agreed(&[slots[0], slots[1], (third, THIRDS[2]), (added, "")]);
    open_slot(FOO, third, added);
    third.check(&format!("CLUSTER COUNTKEYSINSLOT {FOO}"), ":0");
    added.set_slot(FOO, "NODE", added);
    third.set_slot(FOO, "NODE", added);
    let rest = "10923-12181 12183-16383";
    wait_until_agreed(&[slots[0], slots[1], (third, rest), (added, FOO)]);
    second.check("GET foo", &added.moved(FOO));
    added.check("SET foo value", "+OK");
}

#[test]
fn a_server_is_removed_after_it_gave_its_slot_back() {
    let [first, second, third] = &create_before_it_answers();
    let added = &start_member("yes");
    added.meet(first);
    let slots = [(first, THIRDS[0]), (second, THIRDS[1]), (third, THIRDS[2])];
    wait_until_known(&[slots[0], slots[1], slots[2], (added, "")]);
    for (source, target) in [(third, added), (added, third)] {
        open_slot(FOO, source, target);
        for member in [target, source, first, second] {
            member.set_slot(FOO, "NODE", target);
        }
    }
    for member in [first, second, third] {
        wait_until(THIRDS[2].to_string(), || member.slots(third));
        member.check(&format!("CLUSTER FORGET {}", added.id), "+OK");
    }
    added.check("CLUSTER RESET SOFT", "+OK");
    wait_until_known(&slots);
    assert_eq!(added.knows(), expected(&[(added, "")]));
    added.check_all(&[("CLUSTER MYID", &added.id), ("GET foo", NOT_SERVED)]);
}

#[test]
fn a_reset_is_soft_or_hard_and_needs_an_empty_server() {
    let member = start_member("no");
    member.check_all(&[
        ("CLUSTER SET-CONFIG-EPOCH 7", "+OK"),
        ("CLUSTER ADDSLOTSRANGE 0 16383", "+OK"),
    ]);
    wait_until("+OK".to_string(), || member.ask("SET foo value"));
    member.check_all(&[
        ("CLUSTER RESET", HAS_KEYS),
        ("CLUSTER RESET SOFT", HAS_KEYS),
        ("CLUSTER RESET HARD", HAS_KEYS),
        (
            "CLUSTER FLUSHSLOTS",
            "-ERR DB must be empty to perform CLUSTER FLUSHSLOTS.",
        ),
        ("CLUSTER RESET OTHER", "-ERR syntax error"),
        ("FLUSHALL", "+OK"),
        ("CLUSTER RESET SOFT", "+OK"),
        ("CLUSTER MYID", &member.id),
        ("GET foo", NOT_SERVED),
    ]);
    assert_eq!(member.info("cluster_slots_assigned"), "0");
    assert_eq!(member.info("cluster_current_epoch"), "7");
    member.check("CLUSTER RESET HARD", "+OK");
    assert_ne!(member.ask("CLUSTER MYID"), member.id);
    assert_eq!(member.info("cluster_current_epoch"), "0");
    assert_eq!(member.info("cluster_my_epoch"), "0");
}

#[test]
fn slots_are_taken_away() {
    let member = start_member("yes");
    for (line, slots) in [
        ("CLUSTER ADDSLOTSRANGE 0 20", "0-20"),
        ("CLUSTER DELSLOTS 3 5", "0-2 4 6-20"),
        ("CLUSTER DELSLOTSRANGE 0 1 10 19", "2 4 6-9 20"),
        ("CLUSTER ADDSLOTS 3", "2-4 6-9 20"),
        ("CLUSTER FLUSHSLOTS", ""),
        ("CLUSTER FLUSHSLOTS", ""),
    ] {
        member.check(line, "+OK");
        assert_eq!(member.slots(&member), slots, "{line}");
    }
}

#[test]
fn wrong_slots_are_refused() {
    let member = start_member("yes");
    member.check_all(&[
        ("CLUSTER ADDSLOTS 1 2", "+OK"),
        ("CLUSTER ADDSLOTS 3 2", "-ERR Slot 2 is already busy"),
        (
            "CLUSTER ADDSLOTS 5 5",
            "-ERR Slot 5 specified multiple times",
        ),
        ("CLUSTER ADDSLOTS 16384", BAD_SLOT),
        ("CLUSTER ADDSLOTS -1", BAD_SLOT),
        ("CLUSTER ADDSLOTS x", BAD_SLOT),
        ("CLUSTER ADDSLOTSRANGE 2 9", "-ERR Slot 2 is already busy"),
        (
            "CLUSTER ADDSLOTSRANGE 20 25 25 30",
            "-ERR Slot 25 specified multiple times",
        ),
        (
            "CLUSTER ADDSLOTSRANGE 10 5",
            "-ERR start slot number 10 is greater than end slot number 5",
        ),
        (
            "CLUSTER ADDSLOTSRANGE 10",
            "-ERR wrong number of arguments for 'cluster|addslotsrange' command",
        ),
        ("CLUSTER ADDSLOTSRANGE 3 16384", BAD_SLOT),
        ("CLUSTER DELSLOTS 7", "-ERR Slot 7 is already unassigned"),
        (
            "CLUSTER DELSLOTS 1 1",
            "-ERR Slot 1 specified multiple times",
        ),
        ("CLUSTER DELSLOTS 16384", BAD_SLOT),
        (
            "CLUSTER DELSLOTSRANGE 2 3",
            "-ERR Slot 3 is already unassigned",
        ),
        (
            "CLUSTER DELSLOTSRANGE 5 2",
            "-ERR start slot number 5 is greater than end slot number 2",
        ),
        ("CLUSTER SETSLOT 16384 STABLE", BAD_SLOT),
    ]);
    assert_eq!(member.slots(&member), "1-2");
}

#[test]
fn unknown_servers_and_wrong_owners_are_refused() {
    let [first, _, third] = &create_before_it_answers();
    let unknown = format!("-ERR Unknown node {UNKNOWN}");
    let not_known = format!("-ERR I don't know about node {UNKNOWN}");
    let to_itself = format!("CLUSTER SETSLOT 1 MIGRATING {}", first.id);
    let to_third = format!("CLUSTER SETSLOT {FOO} MIGRATING {}", third.id);
    let from_third = format!("CLUSTER SETSLOT 1 IMPORTING {}", third.id);
    first.check_all(&[
        (&format!("CLUSTER FORGET {UNKNOWN}"), &unknown),
        (
            &format!("CLUSTER FORGET {}", first.id),
            "-ERR I tried hard but I can't forget myself...",
        ),
        (&format!("CLUSTER SETSLOT 1 NODE {UNKNOWN}"), &unknown),
        (
            &format!("CLUSTER SETSLOT 1 MIGRATING {UNKNOWN}"),
            &not_known,
        ),
        (
            &format!("CLUSTER SETSLOT {FOO} IMPORTING {UNKNOWN}"),
            &not_known,
        ),
        (&to_itself, "-ERR Target node is myself"),
        (&to_third, "-ERR I'm not the owner of hash slot 12182"),
        (&from_third, "-ERR I'm already the owner of hash slot 1"),
        (
            "CLUSTER SETSLOT 1 OTHER",
            "-ERR Invalid CLUSTER SETSLOT action or number of arguments. Try CLUSTER HELP",
        ),
        ("CLUSTER ADDSLOTS 12182", "-ERR Slot 12182 is already busy"),
        (
            "CLUSTER MEET nowhere 1",
            "-ERR Invalid node address specified: nowhere:1",
        ),
    ]);
}

#[test]
fn epochs_are_set_once_and_bumped() {
    let [first, _, third] = &create_before_it_answers();
    first.check_all(&[
        (
            "CLUSTER SET-CONFIG-EPOCH 9",
            "-ERR The user can assign a config epoch only when the node does not know any other node.",
        ),
        ("CLUSTER BUMPEPOCH", "+BUMPED 4"),
        ("CLUSTER BUMPEPOCH", "+STILL 4"),
    ]);
    assert_eq!(first.info("cluster_my_epoch"), "4");
    wait_until("4".to_string(), || third.info("cluster_current_epoch"));
    assert_eq!(third.info("cluster_my_epoch"), "3");
    let alone = start_member("yes");
    alone.check_all(&[
        (
            "CLUSTER SET-CONFIG-EPOCH -1",
            "-ERR Invalid config epoch specified: -1",
        ),
        (
            "CLUSTER SET-CONFIG-EPOCH x",
            "-ERR value is not an integer or out of range",
        ),
        ("CLUSTER SET-CONFIG-EPOCH 3", "+OK"),
        (
            "CLUSTER SET-CONFIG-EPOCH 4",
            "-ERR Node config epoch is already non-zero",
        ),
    ]);
}

#[test]
fn a_server_started_again_knows_the_cluster() {
    let [first, second, third] = &create_before_it_answers();
    third.start_again();
    let slots = [(first, THIRDS[0]), (second, THIRDS[1]), (third, THIRDS[2])];
    third.check("CLUSTER MYID", &third.id);
    assert_eq!(third.slots(third), THIRDS[2]);
    wait_until_agreed(&slots);
    third.check("GET b", &first.moved("3300"));
    assert_eq!(third.info("cluster_my_epoch"), "3");
}

#[test]
fn a_dead_server_takes_the_cluster_down_until_it_is_back() {
    let [first, second, third] = &create();
    wait_until("+OK".to_string(), || first.ask("SET b value"));
    third.server.kill();
    let states = [
        (first, "master"),
        (second, "master"),
        (third, "master,fail"),
    ];
    for member in [first, second] {
        wait_until(states.map(|(_, flags)| flags.to_string()), || {
            states.map(|(other, _)| member.flags(other))
        });
        wait_until(["fail", "5461", DOWN, DOWN].map(str::to_string), || {
            [
                member.info("cluster_state"),
                member.info("cluster_slots_fail"),
                member.ask("GET b"),
                member.ask("GET foo"),
            ]
        });
    }
    third.start_again();
    wait_until_agreed(&[(first, THIRDS[0]), (second, THIRDS[1]), (third, THIRDS[2])]);
    wait_until("value".to_string(), || first.ask("GET b"));
    wait_until("$-1".to_string(), || third.ask("GET foo"));
}

#[test]
fn a_dead_server_does_not_stop_the_others_without_full_coverage() {
    let [first, second, third] = &create_with("no");
    first.check("SET b value", "+OK");
    third.server.kill();
    for member in [first, second] {
        wait_until(true, || {
            member.ask("CLUSTER NODES").contains(" master,fail ")
        });
        assert_eq!(member.info("cluster_state"), "ok");
        member.check("GET foo", &third.moved(FOO));
    }
    first.check("GET b", "value");
    second.check("SET k value", "+OK");
}
