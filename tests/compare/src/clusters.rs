use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{
    CONNECTIONS, DUMPED_KEYS, KEYS, READER, Random, SAME_SCORE_KEY, SCRIPT_KEYS, Server, Step,
    TIMEOUT, WORD_KEYS, has_word, is_choice, is_one_of, is_scan, read_reply, request,
};

const LAST_SLOT: &str = "12000";
const LEAVING_SLOT: &str = "7365";
const COMING_SLOT: &str = "12182";
const TAGS: [&str; 8] = ["{b}", "{b}", "{b}", "{bar}", "{c}", "{c}", "{foo}", "{a}"];
const SLOTS: [&str; 5] = ["3300", "5061", LEAVING_SLOT, COMING_SLOT, "15495"];
const SWITCHES: [&str; 4] = ["READONLY", "READWRITE", "ASKING", "ASKING"];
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

pub fn start(variable: &str) -> io::Result<[Server; 2]> {
    let (mut first, _) = start_one(variable, "first")?;
    let (second, bus_port) = start_one(variable, "second")?;
    let port = second.port.to_string();
    change(&first, &["CLUSTER", "ADDSLOTSRANGE", "0", LAST_SLOT])?;
    change(&second, &["CLUSTER", "ADDSLOTSRANGE", "12001", "16383"])?;
    change(&first, &["CLUSTER", "MEET", "127.0.0.1", &port, &bus_port])?;
    let deadline = Instant::now() + 5 * TIMEOUT;
    while !(is_ready(&first)? && is_ready(&second)?) {
        if Instant::now() > deadline {
            return Err(io::Error::other(format!("{variable} makes no cluster")));
        }
        sleep(Duration::from_millis(10));
    }
    let id = ask(&second, &["CLUSTER", "MYID"])?;
    let id = id.lines().nth(1).unwrap_or_default();
    change(
        &first,
        &["CLUSTER", "SETSLOT", LEAVING_SLOT, "MIGRATING", id],
    )?;
    change(
        &first,
        &["CLUSTER", "SETSLOT", COMING_SLOT, "IMPORTING", id],
    )?;
    first.hidden_port = Some(second.port);
    Ok([first, second])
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

pub fn any_steps(random: &mut Random) -> Vec<Step> {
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
