use std::sync::{Barrier, Mutex, PoisonError};
use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, connect, exchange, request};

const KEYS: usize = 200;
const HALF: usize = KEYS / 2;
const WORK: Duration = Duration::from_millis(300);
const LIMIT: Duration = Duration::from_secs(10);
const NO_KEY: &str = "-ERR no such key";
const FEW: usize = 4;
const BITS: usize = 8;
const COUNT_ALL: &str = "return redis.call('EXISTS', unpack(KEYS))";
const SET_ALL: &str = "local pairs = {} for _, key in ipairs(KEYS) do \
    pairs[#pairs + 1] = key pairs[#pairs + 1] = ARGV[1] end \
    return redis.call('MSET', unpack(pairs))";
const GET_ALL: &str = "return redis.call('MGET', unpack(KEYS))";
const GET_HIDDEN: &str = "local values = {} for number = 0, ARGV[2] - 1 do \
    values[number + 1] = redis.call('GET', ARGV[1] .. ':' .. number) end return values";

static ONE_TEST: Mutex<()> = Mutex::new(());

type Work<'a> = Box<dyn Fn(&mut Connection, usize) + Sync + 'a>;
type Clients<'a> = Vec<(&'a str, Work<'a>)>;

fn work_together(clients: Clients) {
    assert!(clients.len() >= 6);
    let _alone = ONE_TEST.lock().unwrap_or_else(PoisonError::into_inner);
    let ready = Barrier::new(clients.len());
    let started = Instant::now();
    scope(|scope| {
        for (name, work) in &clients {
            let ready = &ready;
            scope.spawn(move || {
                let mut connection = connect(&format!("the client with {name}: "));
                connection.read_ahead();
                ready.wait();
                let start = Instant::now();
                let mut round = 0;
                while round < 3 || start.elapsed() < WORK {
                    work(&mut connection, round);
                    round += 1;
                }
                connection.finish_sending();
                let (rest, is_closed) = connection.receive_for(LIMIT);
                assert!(
                    rest.is_empty() && is_closed,
                    "{name}: more than the replies"
                );
                let took = start.elapsed();
                assert!(took < LIMIT, "{name}: {round} rounds took {took:?}");
                println!("{name}: {round} rounds");
            });
        }
    });
    println!("all clients: {:?}", started.elapsed());
}

fn names(name: &str, count: usize) -> Vec<String> {
    (0..count).map(|n| format!("{name}:{n}")).collect()
}

fn turned(keys: &[String], round: usize) -> Vec<&str> {
    let start = round * 37 % keys.len();
    let (before, after) = keys.split_at(start);
    let mut turned: Vec<_> = after.iter().chain(before).map(String::as_str).collect();
    if round % 2 == 1 {
        turned.reverse();
    }
    turned
}

fn command(name: &str, words: &[&str]) -> Vec<u8> {
    let words: Vec<_> = [name].iter().chain(words).map(|w| w.as_bytes()).collect();
    request(&words)
}

fn with_value(name: &str, keys: &[&str], value: &str) -> Vec<u8> {
    let pairs: Vec<_> = keys.iter().flat_map(|key| [*key, value]).collect();
    command(name, &pairs)
}

fn eval(script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    let count = keys.len().to_string();
    command("EVAL", &[&[script, &count], keys, values].concat())
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive(connection: &mut Connection) -> Vec<String> {
    let line = receive_line(connection);
    let (kind, rest) = line.split_at(1);
    match (kind, rest.parse::<usize>()) {
        ("*", Ok(count)) => (0..count).flat_map(|_| receive(connection)).collect(),
        ("$", Ok(length)) => {
            let bytes = connection.receive_exactly(length + 2);
            vec![String::from_utf8_lossy(&bytes[..length]).into()]
        }
        _ => vec![line],
    }
}

fn ask(connection: &mut Connection, request: &[u8]) -> Vec<String> {
    connection.send(request);
    receive(connection)
}

fn ask_together(connection: &mut Connection, requests: &[Vec<u8>]) -> Vec<String> {
    connection.send(&requests.concat());
    requests.iter().flat_map(|_| receive(connection)).collect()
}

fn in_transaction(connection: &mut Connection, requests: &[Vec<u8>]) -> Vec<String> {
    connection.send(
        &[
            command("MULTI", &[]),
            requests.concat(),
            command("EXEC", &[]),
        ]
        .concat(),
    );
    connection.expect_reply(OK);
    connection.expect_reply(&b"+QUEUED\r\n".repeat(requests.len()));
    receive(connection)
}

fn number(reply: &str) -> i64 {
    let number = reply.strip_prefix(':').unwrap_or(reply).parse();
    number.unwrap_or_else(|_| panic!("expected a number, received {reply:?}"))
}

fn sum(replies: &[String]) -> i64 {
    replies.iter().map(|reply| number(reply)).sum()
}

fn expect_equal(values: &[String], count: usize) {
    assert_eq!(values.len(), count);
    let others = values.iter().filter(|value| **value != values[0]).count();
    let first = &values[0];
    assert!(
        others == 0,
        "a command half done: {others} of {count} values are not {first:?}"
    );
}

fn expect_all_or_none(reply: &str) -> bool {
    let found = number(reply);
    assert!(
        found == 0 || found == KEYS as i64,
        "a command half done: {found} of {KEYS} keys"
    );
    found > 0
}

fn expect_each_among(replies: &[String], allowed: &[&str]) {
    for reply in replies {
        assert!(
            allowed.contains(&reply.as_str()),
            "expected one of {allowed:?}, received {reply:?}"
        );
    }
}

#[test]
fn mset_of_all_keys() {
    let keys = &names("mset", KEYS);
    let start = with_value("MSET", &turned(keys, 0), "start");
    exchange(&mut connect(""), &start, OK);
    let set = |client: &'static str| -> Work {
        Box::new(move |connection, round| {
            let value = format!("{client}-{round}");
            exchange(
                connection,
                &with_value("MSET", &turned(keys, round), &value),
                OK,
            );
        })
    };
    work_together(vec![
        ("MSET", set("first")),
        ("MSET in another order", set("second")),
        (
            "MSET in a transaction",
            Box::new(|connection, round| {
                let turned = turned(keys, round + 1);
                let set = ["half", "whole"].map(|value| with_value("MSET", &turned, value));
                assert_eq!(in_transaction(connection, &set), ["+OK", "+OK"]);
            }),
        ),
        (
            "MSET in a script",
            Box::new(|connection, round| {
                let value = format!("script-{round}");
                let set = eval(SET_ALL, &turned(keys, round), &[&value]);
                exchange(connection, &set, OK);
            }),
        ),
        (
            "MGET in a transaction",
            Box::new(|connection, round| {
                let get = command("MGET", &turned(keys, round));
                let values = in_transaction(connection, &[get.clone(), get]);
                expect_equal(&values, 2 * KEYS);
            }),
        ),
        (
            "MGET in a script",
            Box::new(|connection, round| {
                let get = eval(GET_ALL, &turned(keys, round), &[]);
                expect_equal(&ask(connection, &get), KEYS);
            }),
        ),
        (
            "GET of keys that the script does not declare",
            Box::new(|connection, _| {
                let get = eval(GET_HIDDEN, &[], &["mset", &KEYS.to_string()]);
                expect_equal(&ask(connection, &get), KEYS);
            }),
        ),
    ]);
}

#[test]
fn del_unlink_and_msetnx_of_all_keys() {
    let keys = &names("msetnx", KEYS);
    let remove = |name: &'static str| -> Work {
        Box::new(move |connection, round| {
            let replies = ask(connection, &command(name, &turned(keys, round)));
            expect_all_or_none(&replies[0]);
        })
    };
    let add = |client: &'static str| -> Work {
        Box::new(move |connection, round| {
            let set = with_value("MSETNX", &turned(keys, round), client);
            expect_each_among(&ask(connection, &set), &[":0", ":1"]);
        })
    };
    work_together(vec![
        ("DEL", remove("DEL")),
        ("UNLINK", remove("UNLINK")),
        ("MSETNX", add("first")),
        ("MSETNX in another order", add("second")),
        (
            "DEL and MSETNX in a transaction",
            Box::new(|connection, round| {
                let turned = turned(keys, round);
                let both = [command("DEL", &turned), with_value("MSETNX", &turned, "x")];
                let replies = in_transaction(connection, &both);
                expect_all_or_none(&replies[0]);
                assert_eq!(replies[1], ":1", "a key came back after DEL");
            }),
        ),
        (
            "EXISTS and MGET in a transaction",
            Box::new(|connection, round| {
                let turned = turned(keys, round);
                let read = ["EXISTS", "MGET"].map(|name| command(name, &turned));
                let replies = in_transaction(connection, &read);
                let is_there = expect_all_or_none(&replies[0]);
                expect_equal(&replies[1..], KEYS);
                assert_eq!(is_there, replies[1] != "$-1");
            }),
        ),
        (
            "EXISTS in a script",
            Box::new(|connection, round| {
                let count = eval(COUNT_ALL, &turned(keys, round), &[]);
                expect_all_or_none(&ask(connection, &count)[0]);
            }),
        ),
    ]);
}

#[test]
fn rename_there_and_back() {
    let keys = &names("rename", KEYS);
    let (here, there) = &keys.split_at(HALF);
    exchange(
        &mut connect(""),
        &with_value("MSET", &turned(here, 0), "v"),
        OK,
    );
    let all = |from: &[String], to: &[String], round| -> Vec<_> {
        let pairs = turned(from, round).into_iter().zip(turned(to, round));
        pairs
            .map(|(from, to)| command("RENAME", &[from, to]))
            .collect()
    };
    let expect_half = |replies: &[String]| {
        let found = number(&replies[0]);
        assert_eq!(found, HALF as i64, "keys found while RENAME runs");
    };
    let moves = |from, to| -> Work {
        Box::new(move |connection, round| {
            let replies = ask_together(connection, &all(from, to, round));
            expect_each_among(&replies, &["+OK", NO_KEY]);
        })
    };
    work_together(vec![
        ("RENAME", moves(here, there)),
        ("RENAME in another order", moves(here, there)),
        ("RENAME back", moves(there, here)),
        ("RENAME back in another order", moves(there, here)),
        (
            "RENAME of all in a transaction",
            Box::new(|connection, round| {
                let mut both = all(here, there, round);
                both.push(command("EXISTS", &turned(there, round)));
                let replies = in_transaction(connection, &both);
                expect_each_among(&replies[..HALF], &["+OK", NO_KEY]);
                expect_half(&replies[HALF..]);
            }),
        ),
        (
            "EXISTS in a transaction",
            Box::new(|connection, round| {
                let count = command("EXISTS", &turned(keys, round));
                expect_half(&in_transaction(connection, &[count]));
            }),
        ),
        (
            "EXISTS in a script",
            Box::new(|connection, round| {
                let count = eval(COUNT_ALL, &turned(keys, round), &[]);
                expect_half(&ask(connection, &count));
            }),
        ),
    ]);
}

#[test]
fn smove_and_sunionstore() {
    let keys = &names("smove", HALF);
    let add = keys
        .iter()
        .map(|key| command("SADD", &[key, &format!("in {key}")]));
    let added = ask_together(&mut connect(""), &add.collect::<Vec<_>>());
    assert_eq!(sum(&added), HALF as i64);
    let all = |back: usize, round| -> Vec<_> {
        let pairs = (0..HALF).map(|step| {
            let member = (step * 7 + round) % HALF;
            let other = (member + HALF / 2) % HALF;
            let sets: [&String; 2] = [&keys[member], &keys[other]];
            let [from, to] = [sets[back], sets[1 - back]];
            command("SMOVE", &[from, to, &format!("in {}", keys[member])])
        });
        pairs.collect()
    };
    let moves = |back| -> Work {
        Box::new(move |connection, round| {
            let replies = ask_together(connection, &all(back, round));
            expect_each_among(&replies, &[":0", ":1"]);
        })
    };
    let unite = |target: &'static str| -> Work {
        Box::new(move |connection, round| {
            let words = [&[target], turned(keys, round).as_slice()].concat();
            let replies = ask(connection, &command("SUNIONSTORE", &words));
            assert_eq!(sum(&replies), HALF as i64, "members in the union");
        })
    };
    let sizes = "local sum = 0 for _, key in ipairs(KEYS) do \
        sum = sum + redis.call('SCARD', key) end return sum";
    work_together(vec![
        ("SMOVE", moves(0)),
        ("SMOVE back", moves(1)),
        ("SUNIONSTORE", unite("union:first")),
        ("SUNIONSTORE in another order", unite("union:second")),
        (
            "SMOVE of all in a transaction",
            Box::new(|connection, round| {
                let replies = in_transaction(connection, &all(round % 2, round));
                expect_each_among(&replies, &[":0", ":1"]);
            }),
        ),
        (
            "SCARD in a transaction",
            Box::new(|connection, round| {
                let turned = turned(keys, round).into_iter();
                let count: Vec<_> = turned.map(|key| command("SCARD", &[key])).collect();
                let replies = in_transaction(connection, &count);
                assert_eq!(sum(&replies), HALF as i64, "members of all sets");
            }),
        ),
        (
            "SCARD in a script",
            Box::new(|connection, round| {
                let replies = ask(connection, &eval(sizes, &turned(keys, round), &[]));
                assert_eq!(sum(&replies), HALF as i64, "members of all sets");
            }),
        ),
    ]);
}

#[test]
fn lmove_between_lists() {
    let keys = &names("lmove", HALF);
    let add = keys.iter().map(|key| command("RPUSH", &[key, "a", "b"]));
    let added = ask_together(&mut connect(""), &add.collect::<Vec<_>>());
    assert_eq!(sum(&added), KEYS as i64);
    let all = |far: usize, round| -> Vec<_> {
        let turned = turned(keys, round);
        let pairs = (0..HALF).map(|from| {
            let ends = [["LEFT", "RIGHT"], ["RIGHT", "LEFT"]][from % 2];
            let to = turned[(from + far) % HALF];
            command("LMOVE", &[turned[from], to, ends[0], ends[1]])
        });
        pairs.collect()
    };
    let moves = |far| -> Work {
        Box::new(move |connection, round| {
            let replies = ask_together(connection, &all(far, round));
            expect_each_among(&replies, &["a", "b", "$-1"]);
        })
    };
    let lengths = "local sum = 0 for _, key in ipairs(KEYS) do \
        sum = sum + redis.call('LLEN', key) end return sum";
    work_together(vec![
        ("LMOVE", moves(1)),
        ("LMOVE to other lists", moves(HALF - 1)),
        ("LMOVE to far lists", moves(HALF / 2)),
        (
            "LMOVE of all in a transaction",
            Box::new(|connection, round| {
                let replies = in_transaction(connection, &all(3, round));
                expect_each_among(&replies, &["a", "b", "$-1"]);
            }),
        ),
        (
            "LLEN in a transaction",
            Box::new(|connection, round| {
                let turned = turned(keys, round).into_iter();
                let count: Vec<_> = turned.map(|key| command("LLEN", &[key])).collect();
                let replies = in_transaction(connection, &count);
                assert_eq!(sum(&replies), KEYS as i64, "values of all lists");
            }),
        ),
        (
            "LLEN in a script",
            Box::new(|connection, round| {
                let replies = ask(connection, &eval(lengths, &turned(keys, round), &[]));
                assert_eq!(sum(&replies), KEYS as i64, "values of all lists");
            }),
        ),
    ]);
}

#[test]
fn copy_and_bitop() {
    let keys = &names("copy", KEYS);
    let (sources, targets) = &keys.split_at(HALF);
    let bit = |round: usize| char::from(1 << (round % (BITS - 1))).to_string();
    exchange(
        &mut connect(""),
        &with_value("MSET", &turned(keys, 0), &bit(0)),
        OK,
    );
    let few = &names("copy-few", FEW);
    let copies = &names("copy-of-few", FEW);
    let start = [turned(few, 0), turned(copies, 0)].concat();
    exchange(&mut connect(""), &with_value("MSET", &start, "v"), OK);
    let copy_few = |n: usize| command("COPY", &[&few[n % FEW], &copies[n % FEW], "REPLACE"]);
    let all = |round| -> Vec<_> {
        let pairs = turned(sources, round)
            .into_iter()
            .zip(turned(targets, round));
        pairs
            .map(|(from, to)| command("COPY", &[from, to, "REPLACE"]))
            .collect()
    };
    let copy = || -> Work {
        Box::new(move |connection, round| {
            let replies = ask_together(connection, &all(round));
            expect_each_among(&replies, &[":1"]);
            let again: Vec<_> = (0..KEYS).map(copy_few).collect();
            expect_each_among(&ask_together(connection, &again), &[":1"]);
        })
    };
    let combine = |operation: &'static str, target: &'static str| -> Work {
        Box::new(move |connection, round| {
            let words = [&[operation, target], turned(sources, round).as_slice()].concat();
            assert_eq!(ask(connection, &command("BITOP", &words)), [":1"]);
            let value = ask(connection, &command("GET", &[target])).concat();
            let bits = value.bytes().map(u8::count_ones).sum::<u32>();
            assert_eq!(bits, 1, "BITOP {operation} saw different values");
        })
    };
    let change_few = |client: &'static str| -> Work {
        Box::new(move |connection, round| {
            for n in 0..FEW {
                let pair = command("MGET", &[&few[n], &copies[n]]);
                let set = command("SET", &[&few[n], &format!("{client}-{round}")]);
                let replies = in_transaction(connection, &[pair, set, copy_few(n)]);
                assert_eq!(replies[0], replies[1], "COPY wrote an old value");
                assert_eq!(replies[2..], ["+OK", ":1"]);
            }
        })
    };
    work_together(vec![
        ("COPY", copy()),
        ("COPY in another order", copy()),
        ("SET and COPY in a transaction", change_few("first")),
        ("SET and COPY in another transaction", change_few("second")),
        ("BITOP OR", combine("OR", "bitop:or")),
        ("BITOP AND", combine("AND", "bitop:and")),
        (
            "MSET and COPY of all in a transaction",
            Box::new(|connection, round| {
                let mut both = vec![with_value("MSET", &turned(sources, round), &bit(round))];
                both.extend(all(round));
                let replies = in_transaction(connection, &both);
                expect_each_among(&replies[1..], &[":1"]);
            }),
        ),
        (
            "MGET of sources and copies in a transaction",
            Box::new(|connection, round| {
                let get = command("MGET", &turned(keys, round));
                expect_equal(&in_transaction(connection, &[get]), KEYS);
            }),
        ),
        (
            "MGET of sources and copies in a script",
            Box::new(|connection, round| {
                let get = eval(GET_ALL, &turned(keys, round), &[]);
                expect_equal(&ask(connection, &get), KEYS);
            }),
        ),
    ]);
}

#[test]
fn transactions_and_scripts_keep_a_sum() {
    let keys = &names("sum", HALF);
    let zero = with_value("MSET", &turned(keys, 0), "0");
    exchange(&mut connect(""), &zero, OK);
    let change = "for number, key in ipairs(KEYS) do \
        redis.call('INCRBY', key, number % 2 == 0 and ARGV[1] or -ARGV[1]) end return 1";
    let change_hidden = "for number = 0, ARGV[1] - 1 do \
        redis.call('INCRBY', 'sum:' .. number, number % 2 == 0 and 3 or -3) end return 1";
    let transaction = || -> Work {
        Box::new(move |connection, round| {
            let turned = turned(keys, round).into_iter().enumerate();
            let add = turned.map(|(n, key)| command(["INCR", "DECR"][n % 2], &[key]));
            in_transaction(connection, &add.collect::<Vec<_>>());
        })
    };
    let script = |by: &'static str| -> Work {
        Box::new(move |connection, round| {
            let add = eval(change, &turned(keys, round), &[by]);
            exchange(connection, &add, b":1\r\n");
        })
    };
    work_together(vec![
        ("INCR and DECR in a transaction", transaction()),
        ("INCR and DECR in another transaction", transaction()),
        ("INCRBY in a script", script("5")),
        ("INCRBY in another script", script("7")),
        (
            "INCRBY of keys that the script does not declare",
            Box::new(|connection, _| {
                let add = eval(change_hidden, &[], &[&HALF.to_string()]);
                exchange(connection, &add, b":1\r\n");
            }),
        ),
        (
            "MGET in a transaction",
            Box::new(|connection, round| {
                let get = command("MGET", &turned(keys, round));
                assert_eq!(sum(&in_transaction(connection, &[get])), 0);
            }),
        ),
        (
            "MGET in a script",
            Box::new(|connection, round| {
                let get = eval(GET_ALL, &turned(keys, round), &[]);
                assert_eq!(sum(&ask(connection, &get)), 0);
            }),
        ),
    ]);
}

#[test]
fn exists_and_touch_next_to_changes() {
    let changing = &names("changing", HALF);
    let kept = &names("kept", HALF);
    let missing = names("missing", HALF / 2);
    let some = &[&kept[..HALF / 2], &missing].concat();
    let mixed = &[&kept[..HALF / 2], &changing[..HALF / 2]].concat();
    let set = with_value("MSET", &turned(kept, 0), "v");
    exchange(&mut connect(""), &set, OK);
    let count = |name: &'static str| -> Work {
        Box::new(move |connection, round| {
            let of = |keys| command(name, &turned(keys, round));
            let found = ask_together(connection, &[of(changing), of(mixed), of(kept), of(some)]);
            let found: Vec<_> = found.iter().map(|reply| number(reply) as usize).collect();
            assert!(found[0] <= HALF, "{name} of 100 keys: {}", found[0]);
            let in_range = (HALF / 2..=HALF).contains(&found[1]);
            assert!(in_range, "{name} with 50 keys that stay: {}", found[1]);
            assert_eq!(found[2..], [HALF, HALF / 2], "{name} of keys that stay");
        })
    };
    let change = |name: &'static str| -> Work {
        Box::new(move |connection, round| {
            let turned = turned(changing, round);
            exchange(connection, &with_value("MSET", &turned, "v"), OK);
            let removed = ask(connection, &command(name, &turned));
            assert!([0, HALF as i64].contains(&number(&removed[0])));
        })
    };
    work_together(vec![
        ("EXISTS", count("EXISTS")),
        ("TOUCH", count("TOUCH")),
        ("MSET and DEL", change("DEL")),
        ("MSET and UNLINK", change("UNLINK")),
        (
            "MSET and DEL in a transaction",
            Box::new(|connection, round| {
                let turned = turned(changing, round);
                let both = [with_value("MSET", &turned, "v"), command("DEL", &turned)];
                assert_eq!(in_transaction(connection, &both), ["+OK", ":100"]);
            }),
        ),
        (
            "EXISTS and TOUCH in a transaction",
            Box::new(|connection, round| {
                let turned = turned(changing, round);
                let both = ["EXISTS", "TOUCH"].map(|name| command(name, &turned));
                let found = in_transaction(connection, &both);
                assert!([":0", ":100"].contains(&found[0].as_str()) && found[0] == found[1]);
            }),
        ),
    ]);
    let mut connection = connect("after the changes: ");
    let set = with_value("MSET", &turned(changing, 0), "v");
    exchange(&mut connection, &set, OK);
    for name in ["EXISTS", "TOUCH"] {
        let all = command(name, &turned(changing, 1));
        exchange(&mut connection, &all, b":100\r\n");
        let twice = command(name, &[turned(some, 0), turned(some, 1)].concat());
        exchange(&mut connection, &twice, b":100\r\n");
    }
}
