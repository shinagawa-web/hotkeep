use std::cell::RefCell;
use std::collections::BTreeMap;
use std::mem;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use crate::clients::Client;
use crate::counts::{self, ERRORS, OF_COMMAND, add_to_command};
use crate::measures::{self, Histogram, hold};
use crate::{Key, Outcome, commands};

pub const DONE: usize = 0;
pub const FAILED: usize = 1;
pub const REJECTED: usize = 2;
const NANOS: usize = 3;
const WORDS: usize = 128;
const WRONG_PERCENTILES: &str = "Invalid latency-tracking-info-percentiles parameters";
const FAR_PERCENTILES: &str =
    "latency-tracking-info-percentiles parameters should sit between [0.0,100.0]";

pub const TRACKING: &str = "latency-tracking";
pub const PERCENTILES: &str = "latency-tracking-info-percentiles";
const OTHER_WORDS: &str = "ERRORSTATS_OVERFLOW";

static NAMES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static CHOSEN: LazyLock<Mutex<Vec<f64>>> = LazyLock::new(|| Mutex::new(vec![50.0, 99.0, 99.9]));
static FIRST_WORDS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

thread_local! {
    static KNOWN: RefCell<BTreeMap<Vec<u8>, usize>> = const { RefCell::new(BTreeMap::new()) };
}

pub struct Tally {
    pub started: Instant,
    calls: Vec<((usize, usize), u64)>,
    words: BTreeMap<String, u64>,
    last_error: Vec<u8>,
}

pub fn find_place(name: &[u8], request: &[Key]) -> usize {
    let known = KNOWN.with_borrow(|known| known.get(name).copied());
    known.unwrap_or_else(|| {
        let place = find_shown(&commands::show_name(name, request));
        if commands::find(name).is_some() && !commands::has_subcommands(name) {
            KNOWN.with_borrow_mut(|known| known.insert(name.into(), place));
        }
        place
    })
}

pub fn find_shown(shown: &[u8]) -> usize {
    let mut names = hold(&NAMES);
    let place = names.iter().position(|name| name == shown);
    place.unwrap_or_else(|| {
        names.push(shown.into());
        names.len() - 1
    })
}

pub fn add_time(place: usize, nanos: u64, count: u64) {
    add_to_command(place, NANOS, nanos * count);
}

fn find_error(reply: &[u8]) -> Option<&[u8]> {
    let is_error = reply.starts_with(b"-");
    let mut lines = reply.split(|byte| *byte == b'\r');
    is_error.then(|| lines.next())?
}

fn first_word(error: &[u8]) -> String {
    let text = String::from_utf8_lossy(&error[1..]);
    let word = text.split_once(' ').map_or("ERR", |(word, _)| word);
    word.replace(':', "_")
}

fn add_errors(word: String, count: u64) {
    counts::add(ERRORS, count);
    let mut words = hold(&FIRST_WORDS);
    let is_kept = words.len() < WORDS || words.contains_key(&word);
    let word = [OTHER_WORDS, &word][usize::from(is_kept)];
    *words.entry(word.into()).or_default() += count;
}

pub fn note(place: usize, request: &[Key], reply: &[u8], client: &mut Client) -> bool {
    let is_refused = mem::take(&mut client.is_refused);
    let told = mem::take(&mut client.script_error);
    let Some(error) = find_error(reply) else {
        add_to_command(place, DONE, 1);
        return false;
    };
    let is_valid = commands::is_valid(&request[0].to_ascii_uppercase(), request);
    let is_rejected = is_refused || !is_valid;
    add_to_command(place, [FAILED, REJECTED][usize::from(is_rejected)], 1);
    if told.is_empty() || !error.starts_with(&told) {
        add_errors(first_word(error), 1);
    }
    is_rejected
}

pub fn note_late(place: usize, reply: &[u8]) {
    if let Some(error) = find_error(reply) {
        let word = first_word(error);
        let is_rejected = ["UNBLOCKED", "REDIRECT", "NOPERM"].contains(&&*word);
        let is_done = ["UNBLOCKED", "REDIRECT"].contains(&&*word);
        add_to_command(place, DONE, u64::from(!is_done).wrapping_neg());
        add_to_command(place, [FAILED, REJECTED][usize::from(is_rejected)], 1);
        add_errors(word, 1);
    }
}

impl Tally {
    pub fn new() -> Tally {
        Tally {
            started: Instant::now(),
            calls: Vec::new(),
            words: BTreeMap::new(),
            last_error: Vec::new(),
        }
    }

    pub fn note(&mut self, place: usize, answer: &Result<Vec<u8>, String>) {
        let refused = answer.as_ref().err().map(|error| format!("-{error}"));
        let kind = [FAILED, REJECTED][usize::from(refused.is_some())];
        let reply = refused.as_deref().map(str::as_bytes);
        let reply = reply.or(answer.as_deref().ok()).unwrap_or_default();
        let error = find_error(reply);
        let kind = error.map_or(DONE, |_| kind);
        self.count((place, kind));
        if let Some(error) = error {
            *self.words.entry(first_word(error)).or_default() += 1;
            self.last_error = error.into();
        }
    }

    fn count(&mut self, call: (usize, usize)) {
        match self.calls.iter_mut().find(|(other, _)| *other == call) {
            Some((_, count)) => *count += 1,
            None => self.calls.push((call, 1)),
        }
    }

    pub fn end(self, client: &mut Client) {
        let called = self.calls.iter().filter(|((_, kind), _)| *kind != REJECTED);
        let called: Vec<_> = called.map(|((place, _), count)| (*place, *count)).collect();
        let count = called.iter().map(|(_, count)| *count as usize).sum();
        client.listed.add_calls(count);
        if !called.is_empty() {
            measures::share_time(self.started, &called);
        }
        for ((place, kind), count) in self.calls {
            add_to_command(place, kind, count);
        }
        for (word, count) in self.words {
            add_errors(word, count);
        }
        client.script_error = self.last_error;
    }
}

pub fn forget_errors() {
    hold(&FIRST_WORDS).clear();
}

fn describe(name: &[u8], [done, failed, rejected, nanos]: [u64; OF_COMMAND]) -> String {
    let name = String::from_utf8_lossy(name);
    let (calls, micros) = (done + failed, nanos / 1000);
    let each = micros as f64 / calls.max(1) as f64;
    format!(
        "cmdstat_{name}:calls={calls},usec={micros},usec_per_call={each:.2},\
         rejected_calls={rejected},failed_calls={failed}\r\n"
    )
}

pub fn describe_commands() -> Option<String> {
    let names = hold(&NAMES).clone();
    let places = names.iter().enumerate();
    let counted = places.map(|(place, name)| (name, counts::of_command(place)));
    let shown = counted.filter(|(name, counts)| !name.is_empty() && counts[..NANOS] != [0; NANOS]);
    let lines = shown.map(|(name, counts)| describe(name, counts));
    Some(format!("# Commandstats\r\n{}", lines.collect::<String>()))
}

pub fn list_times(is_wanted: impl Fn(&[u8]) -> bool) -> Vec<(Vec<u8>, Histogram)> {
    let names = hold(&NAMES).clone();
    let places = names.into_iter().enumerate();
    let wanted = places.filter(|(_, name)| is_wanted(name));
    let called =
        wanted.filter(|(place, _)| counts::of_command(*place)[..REJECTED] != [0; REJECTED]);
    let timed = called.map(|(place, name)| (name, measures::histogram(place)));
    timed
        .filter(|(_, times)| times.iter().any(|count| *count > 0))
        .collect()
}

fn read_percentile(text: &[u8]) -> Outcome<f64> {
    let number = str::from_utf8(text).ok().and_then(|text| text.parse().ok());
    let number = number.filter(|number: &f64| !number.is_nan());
    let number = number.ok_or(WRONG_PERCENTILES)?;
    let is_near = (0.0..=100.0).contains(&number);
    is_near.then_some(number).ok_or(FAR_PERCENTILES)
}

pub fn read_percentiles(text: &[u8]) -> Outcome<Vec<f64>> {
    let parts = text.split(|byte| *byte == b' ');
    let parts = parts.filter(|_| !text.is_empty());
    parts.map(read_percentile).collect()
}

pub fn choose_percentiles(percentiles: Vec<f64>) {
    *hold(&CHOSEN) = percentiles;
}

fn show_percentile(percentile: &f64) -> String {
    let text = format!("{percentile:.6}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

pub fn show_percentiles() -> String {
    let shown: Vec<_> = hold(&CHOSEN).iter().map(show_percentile).collect();
    shown.join(" ")
}

fn find_percentile(times: &Histogram, percentile: f64) -> u64 {
    let calls = times.iter().sum::<u64>() as f64;
    let wanted = (calls * percentile / 100.0).round().max(1.0) as u64;
    let mut sum = 0;
    let lower = times.iter().take_while(|count| {
        sum += **count;
        sum < wanted
    });
    1 << lower.count()
}

fn describe_percentiles((name, times): (Vec<u8>, Histogram)) -> String {
    let name = String::from_utf8_lossy(&name);
    let chosen = hold(&CHOSEN);
    let values = chosen.iter().map(|percentile| {
        let micros = find_percentile(&times, *percentile);
        format!("p{}={micros}.000", show_percentile(percentile))
    });
    let values: Vec<_> = values.collect();
    format!("latency_percentiles_usec_{name}:{}\r\n", values.join(","))
}

pub fn describe_times() -> Option<String> {
    let lines = list_times(|_| measures::is_timed())
        .into_iter()
        .map(describe_percentiles);
    Some(format!("# Latencystats\r\n{}", lines.collect::<String>()))
}

pub fn describe_errors() -> Option<String> {
    let words = hold(&FIRST_WORDS);
    let lines = words.iter();
    let lines = lines.map(|(word, count)| format!("errorstat_{word}:count={count}\r\n"));
    Some(format!("# Errorstats\r\n{}", lines.collect::<String>()))
}
