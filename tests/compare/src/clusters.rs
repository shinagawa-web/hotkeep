use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{
    CONNECTIONS, DUMPED_KEYS, KEYS, MOVER, OTHER, READER, Random, SAME_SCORE_KEY, SCRIPT_KEYS,
    SUBSCRIBER, Server, Step, TIMEOUT, WORD_KEYS, compare_all, has_word, is_choice, is_one_of,
    is_scan, read_reply, request,
};

const LAST_SLOT: &str = "12000";
const LEAVING_SLOT: &str = "7365";
const COMING_SLOT: &str = "12182";
const TAGS: [&str; 8] = ["{b}", "{b}", "{b}", "{bar}", "{c}", "{c}", "{foo}", "{a}"];
const SLOTS: [&str; 5] = ["3300", "5061", LEAVING_SLOT, COMING_SLOT, "15495"];
const SWITCHES: [&str; 4] = ["READONLY", "READWRITE", "ASKING", "ASKING"];
type AnySteps = fn(&mut Random) -> Vec<Step>;

const COMING: &[u8] = b"{foo}";

fn ask(server: &Server, words: &[&str]) -> io::Result<String> {
    let words: Vec<_> = words.iter().map(|&word| word.into()).collect();
    let mut connection = server.connect()?;
    connection.get_mut().write_all(&request(&words))?;
    let mut reply = Vec::new();
    read_reply(&mut connection, &mut reply)?;
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

fn change(server: &Server, words: &[&str]) -> io::Result<()> {
    let reply = ask(server, words)?;
    let error = || io::Error::other(format!("{words:?}: {reply}"));
    (reply == "+OK\r\n").then_some(()).ok_or_else(error)
}

fn start_one(variable: &str, name: &str) -> io::Result<(Server, String)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let bus_port = listener.local_addr()?.port().to_string();
    drop(listener);
    let options = ["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    Ok((Server::start_with(variable, name, &options)?, bus_port))
}

fn is_ready(server: &Server) -> io::Result<bool> {
    let nodes = ask(server, &["CLUSTER", "NODES"])?;
    let is_known = [" 0-12000", " 12001-16383"].map(|slots| nodes.contains(slots));
    let info = ask(server, &["CLUSTER", "INFO"])?;
    Ok(is_known == [true; 2] && info.contains("cluster_state:ok"))
}

fn wait_until(name: &str, mut is_done: impl FnMut() -> io::Result<bool>) -> io::Result<()> {
    let deadline = Instant::now() + 5 * TIMEOUT;
    while !is_done()? {
        if Instant::now() > deadline {
            return Err(io::Error::other(format!("it takes too long: {name}")));
        }
        sleep(Duration::from_micros(50));
    }
    Ok(())
}

fn id_of(server: &Server) -> io::Result<String> {
    let id = ask(server, &["CLUSTER", "MYID"])?;
    Ok(id.lines().nth(1).unwrap_or_default().into())
}

fn set_slot(server: &Server, slot: &str, state: &str, id: &str) -> io::Result<()> {
    change(server, &["CLUSTER", "SETSLOT", slot, state, id])
}

fn start_replica(variable: &str, name: &str, primary: &Server) -> io::Result<Server> {
    let (mut replica, bus_port) = start_one(variable, name)?;
    let port = replica.port.to_string();
    // Valkey waits five seconds for more replicas otherwise.
    ask(primary, &["CONFIG", "SET", "repl-diskless-sync-delay", "0"])?;
    change(primary, &["CLUSTER", "MEET", "127.0.0.1", &port, &bus_port])?;
    let id = id_of(primary)?;
    wait_until("the replica knows the cluster", || is_ready(&replica))?;
    change(&replica, &["CLUSTER", "REPLICATE", &id])?;
    wait_until("the replica has a copy", || {
        Ok(ask(&replica, &["INFO", "replication"])?.contains("master_link_status:up"))
    })?;
    replica.other_port = Some(primary.port);
    replica.is_replica = true;
    Ok(replica)
}

fn start_pair(variable: &str) -> io::Result<[Server; 2]> {
    let (first, _) = start_one(variable, "first")?;
    let (second, bus_port) = start_one(variable, "second")?;
    let port = second.port.to_string();
    change(&first, &["CLUSTER", "ADDSLOTSRANGE", "0", LAST_SLOT])?;
    change(&second, &["CLUSTER", "ADDSLOTSRANGE", "12001", "16383"])?;
    change(&first, &["CLUSTER", "MEET", "127.0.0.1", &port, &bus_port])?;
    wait_until("the servers make a cluster", || {
        Ok(is_ready(&first)? && is_ready(&second)?)
    })?;
    Ok([first, second])
}

fn mark_slots(first: &Server, ids: &[String; 2], other: &Server) -> io::Result<()> {
    set_slot(first, LEAVING_SLOT, "MIGRATING", &ids[1])?;
    set_slot(first, COMING_SLOT, "IMPORTING", &ids[1])?;
    set_slot(other, LEAVING_SLOT, "IMPORTING", &ids[0])?;
    set_slot(other, COMING_SLOT, "MIGRATING", &ids[0])
}

fn start_moving(variable: &str) -> io::Result<[Server; 2]> {
    let [mut first, second] = start_pair(variable)?;
    mark_slots(&first, &[id_of(&first)?, id_of(&second)?], &second)?;
    first.hidden_ports = vec![second.port, first.port];
    first.other_port = Some(second.port);
    Ok([first, second])
}

fn start_replicas(variable: &str) -> io::Result<[Server; 4]> {
    let [first, second] = start_pair(variable)?;
    let mut replicas = [
        start_replica(variable, "third", &first)?,
        start_replica(variable, "fourth", &second)?,
    ];
    mark_slots(&first, &[id_of(&first)?, id_of(&second)?], &second)?;
    let [third, fourth] = &mut replicas;
    let ports = vec![second.port, first.port, third.port, fourth.port];
    third.hidden_ports.clone_from(&ports);
    fourth.hidden_ports = ports;
    let [third, fourth] = replicas;
    for (replica, primary) in [(&third, &first), (&fourth, &second)] {
        wait_until("the replica knows the slots", || {
            Ok(is_ready(replica)? && ask(primary, &["WAIT", "1", "100"])?.starts_with(":1"))
        })?;
    }
    Ok([third, fourth, first, second])
}

pub fn main(names: [&str; 2], start: Instant) -> io::Result<ExitCode> {
    let kind = std::env::args().nth(2);
    let runs = |name| kind.as_deref().is_none_or(|kind| kind == name);
    if runs("open") || runs("moved") {
        let [valkey, hotkeep] = [start_moving(names[0])?, start_moving(names[1])?];
        let ([valkey, _other_valkey], [hotkeep, _other_hotkeep]) = (valkey, hotkeep);
        let servers = [valkey, hotkeep];
        for (name, steps) in [("open", any_steps as AnySteps), ("moved", any_moving_steps)] {
            if runs(name) && compare_all(&servers, steps, start)? == ExitCode::FAILURE {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    if runs("replicas") {
        let [valkey, hotkeep] = [start_replicas(names[0])?, start_replicas(names[1])?];
        let [valkey, other_valkey, _first_valkey, _second_valkey] = valkey;
        let [hotkeep, other_hotkeep, _first_hotkeep, _second_hotkeep] = hotkeep;
        for servers in [[valkey, hotkeep], [other_valkey, other_hotkeep]] {
            if compare_all(&servers, any_replica_steps, start)? == ExitCode::FAILURE {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn is_key(word: &[u8]) -> bool {
    let is_number = word.first().is_some_and(u8::is_ascii_digit);
    let is_named = KEYS.contains(&word) || SCRIPT_KEYS.contains(&word) || word == SAME_SCORE_KEY;
    let is_other = WORD_KEYS.contains(&word) || DUMPED_KEYS.contains(&word);
    let is_marked = word.len() == 2 && word[0] == b'#';
    !is_number && (is_named || is_other || is_marked)
}

fn add_tags(random: &mut Random, usual: &str, words: &mut [Vec<u8>]) {
    let can_leave = is_one_of(words, &["MOVE"]) || has_word(words, b"DB");
    let usual = if can_leave { TAGS[0] } else { usual };
    let is_mixed = random.below(8) == 0 && !can_leave;
    for word in words.iter_mut().skip(1).filter(|word| is_key(word)) {
        let tag = [usual, random.pick(&TAGS)][usize::from(is_mixed)];
        word.splice(..0, tag.bytes());
    }
}

fn any_switch(random: &mut Random, step: &Step) -> Option<&'static str> {
    let is_coming = step.words.iter().any(|word| word.starts_with(COMING));
    let is_followed = is_scan(&step.words) || is_choice(&step.words);
    let is_due = random.below(if is_coming { 2 } else { 40 }) == 0;
    let switch = [random.pick(&SWITCHES), "ASKING"][usize::from(is_coming)];
    (is_due && !is_followed && step.connection < CONNECTIONS).then_some(switch)
}

fn to_step(connection: usize, words: &[&str]) -> Step {
    Step {
        connection,
        with_last: false,
        words: words.iter().map(|&word| word.into()).collect(),
    }
}

fn any_steps(random: &mut Random) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut usual = TAGS[0];
    for mut step in crate::any_steps(random) {
        if random.below(4) == 0 {
            usual = random.pick(&TAGS);
        }
        add_tags(random, usual, &mut step.words);
        if let Some(switch) = any_switch(random, &step) {
            let with_last = std::mem::replace(&mut step.with_last, true);
            let switch = to_step(step.connection, &[switch]);
            steps.push(Step {
                with_last,
                ..switch
            });
        }
        steps.push(step);
        if random.below(40) == 0 {
            let slot = random.pick(&SLOTS);
            steps.push(to_step(READER, &["CLUSTER", "COUNTKEYSINSLOT", slot]));
        }
    }
    for slot in SLOTS {
        steps.push(to_step(READER, &["CLUSTER", "COUNTKEYSINSLOT", slot]));
        steps.push(to_step(READER, &["CLUSTER", "GETKEYSINSLOT", slot, "1000"]));
    }
    steps.push(to_step(READER, &["DBSIZE"]));
    steps
}

fn is_published(words: &[Vec<u8>]) -> bool {
    let is_part = |word: &Vec<u8>| {
        word.to_ascii_uppercase()
            .windows(7)
            .any(|part| part == b"PUBLISH")
    };
    words.iter().any(is_part)
}

/// Messages come from the other server at any time, so only one server sends them.
fn send_to_other(steps: &mut [Step], connection: usize) {
    for step in steps
        .iter_mut()
        .filter(|step| step.connection == connection)
    {
        step.connection = OTHER;
        if is_published(&step.words) {
            step.words = vec![b"PING".to_vec()];
        }
    }
}

fn names_consumers(words: &[Vec<u8>]) -> bool {
    let is_part = |word: &Vec<u8>| {
        word.to_ascii_uppercase()
            .windows(5)
            .any(|part| part == b"XINFO")
    };
    words.iter().any(is_part)
}

fn any_replica_steps(random: &mut Random) -> Vec<Step> {
    let mut steps = any_steps(random);
    send_to_other(&mut steps, 0);
    for step in &mut steps {
        if step.connection == READER && is_one_of(&step.words, &["XGROUP"]) {
            step.connection = crate::WRITER;
        }
    }
    // A replica of Valkey is not told of consumers that got no entry, one of hotkeep is.
    steps.retain(|step| step.connection == OTHER || !names_consumers(&step.words));
    // A reader that waits gets one or two entries when they come to the replica together.
    for step in steps.iter_mut().filter(|step| step.connection == OTHER) {
        step.with_last = false;
    }
    for connection in [1, 2, crate::WAITER, SUBSCRIBER] {
        if random.below(4) > 0 {
            steps.insert(0, to_step(connection, &["READONLY"]));
        }
    }
    steps.insert(0, to_step(READER, &["READONLY"]));
    steps
}

fn any_moving_steps(random: &mut Random) -> Vec<Step> {
    let mut steps = any_steps(random);
    send_to_other(&mut steps, 2);
    let mut changes = vec![["GIVE", LEAVING_SLOT], ["TAKE", COMING_SLOT]];
    if random.below(2) == 0 {
        changes.swap(0, 1);
    }
    changes.truncate(1 + random.below(2));
    if random.below(3) == 0 {
        let slot = random.pick(&["3300", "5061"]);
        let place = random.below(changes.len() + 1);
        changes.splice(place..place, [["DELSLOTS", slot], ["ADDSLOTS", slot]]);
    }
    let mut place = 0;
    for change in changes {
        place += 5 + random.below(30);
        steps.insert(place.min(steps.len()), to_step(MOVER, &change));
    }
    steps.insert(0, to_step(MOVER, &["RESET"]));
    steps
}

pub fn is_reset(step: &Step) -> bool {
    step.connection == MOVER && is_one_of(&step.words, &["RESET"])
}

pub fn is_change_of_slots(step: &Step) -> bool {
    step.connection == MOVER && is_one_of(&step.words, &["DELSLOTS", "ADDSLOTS"])
}

fn offset_in(server: u16, name: &str) -> io::Result<u64> {
    let info = ask_port(server, &[b"INFO".to_vec(), b"replication".to_vec()])?;
    let info = String::from_utf8_lossy(&info).into_owned();
    let value = info.lines().find_map(|line| line.strip_prefix(name));
    let value = value.and_then(|value| value.parse().ok());
    value.ok_or_else(|| io::Error::other(info))
}

pub fn wait_for_writes(replica: &Server) -> io::Result<()> {
    let Some(primary) = replica.other_port.filter(|_| replica.is_replica) else {
        return Ok(());
    };
    let written = offset_in(primary, "master_repl_offset:")?;
    wait_until("the replica has all writes", || {
        Ok(offset_in(replica.port, "slave_repl_offset:")? >= written)
    })
}

fn ask_port(port: u16, words: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    let mut connection = Server::connect_to(port)?;
    connection.get_mut().write_all(&request(words))?;
    let mut reply = Vec::new();
    read_reply(&mut connection, &mut reply)?;
    Ok(reply)
}

fn change_port(port: u16, line: &str) -> io::Result<()> {
    let words: Vec<_> = line.split(' ').map(|word| word.into()).collect();
    let reply = ask_port(port, &words)?;
    let error = || io::Error::other(format!("{line}: {}", reply.escape_ascii()));
    (reply == b"+OK\r\n").then_some(()).ok_or_else(error)
}

fn id_at(port: u16) -> io::Result<String> {
    let id = ask_port(port, &[b"CLUSTER".to_vec(), b"MYID".to_vec()])?;
    Ok(String::from_utf8_lossy(&id[5..45]).into_owned())
}

fn keys_of(port: u16, slot: &str) -> io::Result<Vec<Vec<u8>>> {
    let words = ["CLUSTER", "GETKEYSINSLOT", slot, "10000"].map(|word| word.into());
    let reply = ask_port(port, &words)?;
    let (_, keys) = crate::sort_fields(&reply, 1).ok_or(io::ErrorKind::InvalidData)?;
    let text = |key: Vec<u8>| {
        let start = key.iter().position(|byte| *byte == b'\n').unwrap_or(0) + 1;
        key[start..key.len() - 2].to_vec()
    };
    Ok(keys.into_iter().map(text).collect())
}

fn epochs_at(port: u16) -> io::Result<BTreeMap<String, u64>> {
    let nodes = ask_port(port, &[b"CLUSTER".to_vec(), b"NODES".to_vec()])?;
    let nodes = String::from_utf8_lossy(&nodes);
    let read = |line: &str| {
        let mut parts = line.split(' ');
        Some((parts.next()?.into(), parts.nth(5)?.parse().ok()?))
    };
    Ok(nodes.lines().filter_map(read).collect())
}

/// A server that takes a slot goes one above the epochs that it knows. If the other one has
/// a higher epoch by then, a message that it sent before takes the slot back.
fn wait_for_epochs(ports: [u16; 2]) -> io::Result<()> {
    wait_until("both servers know the epochs", || {
        let [first, second] = [epochs_at(ports[0])?, epochs_at(ports[1])?];
        let different: BTreeSet<_> = first.values().collect();
        Ok(first == second && different.len() == ports.len())
    })
}

/// The new owner is told first, so that the slot always has an owner.
fn hand_over(from: u16, to: u16, slot: &str) -> io::Result<()> {
    let keys = keys_of(from, slot)?;
    if !keys.is_empty() {
        let line = format!("MIGRATE 127.0.0.1 {to}  0 3000 REPLACE KEYS");
        let mut words: Vec<Vec<u8>> = line.split(' ').map(|word| word.into()).collect();
        words.extend(keys);
        let reply = ask_port(from, &words)?;
        if reply != b"+OK\r\n" {
            return Err(io::Error::other(reply.escape_ascii().to_string()));
        }
    }
    let id = id_at(to)?;
    [to, from]
        .iter()
        .try_for_each(|port| change_port(*port, &format!("CLUSTER SETSLOT {slot} NODE {id}")))?;
    wait_for_epochs([from, to])
}

fn reset(first: u16, second: u16) -> io::Result<()> {
    wait_for_epochs([first, second])?;
    let ids = [id_at(first)?, id_at(second)?];
    for (slot, owner) in [(LEAVING_SLOT, 0), (COMING_SLOT, 1)] {
        let ports = [first, second];
        // Only an import gives the slot a new epoch. It is refused if the slot is there already.
        let import = ["CLUSTER", "SETSLOT", slot, "IMPORTING", &ids[1 - owner]];
        ask_port(ports[owner], &import.map(|word| word.into()))?;
        for port in [ports[owner], ports[1 - owner]] {
            change_port(port, &format!("CLUSTER SETSLOT {slot} NODE {}", ids[owner]))?;
        }
        let line = format!("CLUSTER SETSLOT {slot} MIGRATING {}", ids[1 - owner]);
        change_port(ports[owner], &line)?;
        let line = format!("CLUSTER SETSLOT {slot} IMPORTING {}", ids[owner]);
        change_port(ports[1 - owner], &line)?;
        wait_for_epochs(ports)?;
    }
    for slot in ["3300", "5061"] {
        // It has an owner already unless the sequence before ended too early.
        let words = ["CLUSTER", "ADDSLOTS", slot].map(|word| word.into());
        ask_port(first, &words)?;
    }
    Ok(())
}

pub fn move_slot(server: &Server, words: &[Vec<u8>]) -> io::Result<()> {
    let first = server.port;
    let second = server.other_port.ok_or(io::ErrorKind::InvalidInput)?;
    let words = words.iter().map(|word| String::from_utf8_lossy(word));
    let words: Vec<_> = words.collect();
    match &words[0][..] {
        "GIVE" => hand_over(first, second, &words[1]),
        "TAKE" => hand_over(second, first, &words[1]),
        "RESET" => reset(first, second),
        _ => {
            // The other of the two changes can be missing while a sequence is made shorter.
            let words = ["CLUSTER", &words[0], &words[1]].map(|word| word.into());
            ask_port(first, &words).map(drop)
        }
    }
}
