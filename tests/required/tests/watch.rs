use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, exchange, get, key, on_connection, on_connections, request, run, set,
    then_disconnect, then_reset,
};

type Step<'a> = (&'a str, &'a [u8]);

const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const DISCARD_NO_MULTI: &[u8] = b"-ERR DISCARD without MULTI\r\n";
const WATCH_INSIDE: &[u8] = b"-ERR Command 'watch' not allowed inside a transaction\r\n";
const NESTED: &[u8] = b"-ERR Command 'multi' not allowed inside a transaction\r\n";
const WATCH_COUNT: &[u8] = b"-ERR wrong number of arguments for 'watch' command\r\n";
const UNWATCH_COUNT: &[u8] = b"-ERR wrong number of arguments for 'unwatch' command\r\n";
const MULTI_COUNT: &[u8] = b"-ERR wrong number of arguments for 'multi' command\r\n";
const DISCARD_COUNT: &[u8] = b"-ERR wrong number of arguments for 'discard' command\r\n";
const GET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'get' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const MANY: usize = 5_000;

fn on_two(exchanges: impl FnOnce(&mut Connection, &mut Connection)) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        exchanges(watcher, other);
    });
}

fn transaction(connection: &mut Connection, reply: &[u8]) {
    run(connection, "MULTI", OK);
    run(connection, "PING", QUEUED);
    run(connection, "EXEC", reply);
}

fn check(name: &str, start: &[Step], change: Step, result: &[u8]) {
    let (line, reply) = change;
    println!("{line}");
    on_two(|watcher, other| {
        for (number, by_other) in [true, false].into_iter().enumerate() {
            let key = format!("{name}-{number}");
            let on_key = |line: &str| line.replace("KEY", &key);
            other.send(&request(&[b"DEL", key.as_bytes()]));
            other.receive_exactly(ZERO.len());
            for (line, reply) in start {
                run(watcher, &on_key(line), reply);
            }
            run(watcher, &format!("WATCH {key}"), OK);
            let client = if by_other { &mut *other } else { &mut *watcher };
            run(client, &on_key(line), reply);
            transaction(watcher, result);
            transaction(watcher, PONG);
        }
    });
}

fn check_all(name: &str, start: &[Step], changed: &[Step], unchanged: &[Step]) {
    for step in changed {
        check(name, start, *step, REFUSED);
    }
    for step in unchanged {
        check(name, start, *step, PONG);
    }
}

fn check_end_of_watching(name: &str, steps: &[Step], result: &[u8]) {
    on_two(|watcher, other| {
        for changed_first in [false, true] {
            run(watcher, &format!("WATCH {name}"), OK);
            if changed_first {
                run(other, &format!("SET {name} before"), OK);
            }
            for (line, reply) in steps {
                run(watcher, line, reply);
            }
            if !changed_first {
                run(other, &format!("SET {name} after"), OK);
            }
            transaction(watcher, result);
        }
    });
}

fn hello_3(connection: &mut Connection) {
    let end = b"$12\r\nend of hello\r\n";
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(end) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn nothing_changed() {
    on_connection(|connection| {
        run(connection, "SET same 1", OK);
        run(connection, "WATCH same", OK);
        run(connection, "GET same", b"$1\r\n1\r\n");
        run(connection, "MULTI", OK);
        run(connection, "INCR same", QUEUED);
        run(connection, "INCR same", QUEUED);
        run(connection, "EXEC", b"*2\r\n:2\r\n:3\r\n");
        run(connection, "GET same", b"$1\r\n3\r\n");
    });
}

#[test]
fn changed_by_another_client() {
    on_two(|watcher, other| {
        run(watcher, "SET changed 1", OK);
        run(watcher, "WATCH changed", OK);
        run(other, "SET changed 5", OK);
        run(watcher, "MULTI", OK);
        run(watcher, "SET changed 2", QUEUED);
        run(watcher, "SET changed-too 2", QUEUED);
        run(watcher, "EXEC", REFUSED);
        run(watcher, "EXEC", NO_MULTI);
        run(watcher, "GET changed", b"$1\r\n5\r\n");
        run(watcher, "GET changed-too", MISSING);
    });
}

#[test]
fn changed_after_multi() {
    on_two(|watcher, other| {
        run(watcher, "WATCH late", OK);
        run(watcher, "MULTI", OK);
        run(watcher, "SET late inside", QUEUED);
        run(other, "SET late outside", OK);
        run(watcher, "EXEC", REFUSED);
        run(watcher, "GET late", b"$7\r\noutside\r\n");
    });
}

#[test]
fn changed_after_hello_3() {
    on_two(|watcher, other| {
        hello_3(watcher);
        run(watcher, "WATCH three", OK);
        transaction(watcher, PONG);
        run(watcher, "WATCH three", OK);
        run(other, "SET three 5", OK);
        transaction(watcher, b"_\r\n");
        run(watcher, "EXEC", NO_MULTI);
        transaction(watcher, PONG);
    });
}

#[test]
fn hello_3_after_the_change() {
    on_two(|watcher, other| {
        run(watcher, "WATCH hello-late", OK);
        run(other, "SET hello-late 5", OK);
        hello_3(watcher);
        transaction(watcher, b"_\r\n");
    });
}

#[test]
fn text() {
    check_all(
        "text",
        &[("SET KEY 1", OK)],
        &[
            ("SET KEY 1", OK),
            ("SET KEY 2", OK),
            ("SET KEY 1 XX", OK),
            ("SETEX KEY 100 1", OK),
            ("INCR KEY", b":2\r\n"),
            ("DECR KEY", ZERO),
            ("INCRBY KEY 0", ONE),
            ("DEL KEY", ONE),
            ("EXPIRE KEY 100", ONE),
            ("EXPIRE KEY 0", ONE),
        ],
        &[
            ("SET KEY 2 NX", MISSING),
            ("GET KEY", b"$1\r\n1\r\n"),
            ("TTL KEY", b":-1\r\n"),
            ("EXISTS KEY", ONE),
            ("INCRBY KEY x", NO_NUMBER),
            ("HSET KEY f v", WRONG_TYPE),
            ("LPUSH KEY a", WRONG_TYPE),
            ("SADD KEY a", WRONG_TYPE),
            ("ZADD KEY 1 a", WRONG_TYPE),
        ],
    );
}

#[test]
fn text_with_an_expiry() {
    check_all(
        "expiry",
        &[("SET KEY 1 EX 100", OK)],
        &[("EXPIRE KEY 100", ONE), ("SET KEY 1", OK)],
        &[("GET KEY", b"$1\r\n1\r\n")],
    );
}

#[test]
fn missing_key() {
    check_all(
        "missing",
        &[],
        &[
            ("SET KEY 1", OK),
            ("SET KEY 1 NX", OK),
            ("INCR KEY", ONE),
            ("HSET KEY f v", ONE),
            ("RPUSH KEY a", ONE),
            ("SADD KEY a", ONE),
            ("ZADD KEY 1 a", ONE),
        ],
        &[
            ("PING", b"+PONG\r\n"),
            ("GET KEY", MISSING),
            ("DEL KEY", ZERO),
            ("EXPIRE KEY 100", ZERO),
            ("SET KEY 1 XX", MISSING),
            ("HDEL KEY f", ZERO),
            ("LPOP KEY", MISSING),
            ("LTRIM KEY 0 1", OK),
            ("SREM KEY a", ZERO),
            ("ZREM KEY a", ZERO),
        ],
    );
}

#[test]
fn hash() {
    check_all(
        "hash",
        &[("HSET KEY f 1 g 2", b":2\r\n")],
        &[
            ("HSET KEY f 1", ZERO),
            ("HSET KEY f 2", ZERO),
            ("HSET KEY new 1", ONE),
            ("HMSET KEY f 1", OK),
            ("HSETNX KEY new 1", ONE),
            ("HINCRBY KEY f 0", ONE),
            ("HDEL KEY f", ONE),
            ("HDEL KEY f g", b":2\r\n"),
            ("EXPIRE KEY 100", ONE),
            ("DEL KEY", ONE),
        ],
        &[
            ("HDEL KEY no", ZERO),
            ("HSETNX KEY f 2", ZERO),
            ("HINCRBY KEY f x", NO_NUMBER),
            ("HGET KEY f", b"$1\r\n1\r\n"),
            ("HLEN KEY", b":2\r\n"),
            ("GET KEY", WRONG_TYPE),
        ],
    );
}

#[test]
fn list() {
    check_all(
        "list",
        &[("RPUSH KEY a b", b":2\r\n")],
        &[
            ("LPUSH KEY c", b":3\r\n"),
            ("RPUSH KEY c", b":3\r\n"),
            ("LPOP KEY", b"$1\r\na\r\n"),
            ("RPOP KEY", b"$1\r\nb\r\n"),
            ("LPOP KEY 2", b"*2\r\n$1\r\na\r\n$1\r\nb\r\n"),
            ("LTRIM KEY 0 0", OK),
            ("LTRIM KEY 5 9", OK),
            ("EXPIRE KEY 100", ONE),
            ("DEL KEY", ONE),
        ],
        &[
            ("LPOP KEY 0", EMPTY),
            ("LTRIM KEY 0 -1", OK),
            ("LRANGE KEY 0 -1", b"*2\r\n$1\r\na\r\n$1\r\nb\r\n"),
            ("LLEN KEY", b":2\r\n"),
            ("GET KEY", WRONG_TYPE),
        ],
    );
}

#[test]
fn set_of_members() {
    check_all(
        "set",
        &[("SADD KEY a b", b":2\r\n")],
        &[
            ("SADD KEY c", ONE),
            ("SADD KEY a c", ONE),
            ("SREM KEY a", ONE),
            ("SREM KEY a b", b":2\r\n"),
            ("EXPIRE KEY 100", ONE),
            ("DEL KEY", ONE),
        ],
        &[
            ("SADD KEY a", ZERO),
            ("SREM KEY no", ZERO),
            ("SPOP KEY 0", EMPTY),
            ("SCARD KEY", b":2\r\n"),
            ("SISMEMBER KEY a", ONE),
            ("GET KEY", WRONG_TYPE),
        ],
    );
    let one = [("SADD KEY a", ONE)];
    check("set-pop", &one, ("SPOP KEY", b"$1\r\na\r\n"), REFUSED);
}

#[test]
fn sorted_set() {
    check_all(
        "sorted-set",
        &[("ZADD KEY 1 a 2 b", b":2\r\n")],
        &[
            ("ZADD KEY 3 a", ZERO),
            ("ZADD KEY 1 c", ONE),
            ("ZINCRBY KEY 1 a", b"$1\r\n2\r\n"),
            ("ZREM KEY a", ONE),
            ("ZREM KEY a b", b":2\r\n"),
            ("EXPIRE KEY 100", ONE),
            ("DEL KEY", ONE),
        ],
        &[
            ("ZADD KEY 1 a", ZERO),
            ("ZADD KEY NX 5 a", ZERO),
            ("ZADD KEY XX 1 c", ZERO),
            ("ZINCRBY KEY 0 a", b"$1\r\n1\r\n"),
            ("ZREM KEY no", ZERO),
            ("ZSCORE KEY a", b"$1\r\n1\r\n"),
            ("GET KEY", WRONG_TYPE),
        ],
    );
}

#[test]
fn made_and_deleted_again() {
    on_two(|watcher, other| {
        run(watcher, "WATCH again", OK);
        run(other, "SET again 1", OK);
        run(other, "DEL again", ONE);
        transaction(watcher, REFUSED);
    });
}

#[test]
fn expires_before_exec() {
    on_two(|watcher, other| {
        for (connection, key) in [(&mut *watcher, b"expires-1"), (&mut *other, b"expires-2")] {
            let start = [
                request(&[b"SET", key, b"1", b"PX", b"500"]),
                request(&[b"WATCH", key]),
            ];
            exchange(connection, &start.concat(), &OK.repeat(2));
        }
        sleep(Duration::from_millis(600));
        transaction(watcher, REFUSED);
        run(watcher, "GET expires-2", MISSING);
        transaction(other, REFUSED);
    });
}

#[test]
fn expired_before_watch() {
    on_two(|watcher, other| {
        for number in 0..50 {
            let key = key("expired", number);
            exchange(watcher, &request(&[b"SET", &key, b"1", b"PX", b"1"]), OK);
        }
        sleep(Duration::from_millis(5));
        for number in 0..50 {
            exchange(watcher, &request(&[b"WATCH", &key("expired", number)]), OK);
        }
        get(other, &key("expired", 0), MISSING);
        sleep(Duration::from_millis(300));
        transaction(watcher, PONG);

        run(watcher, "SET expired-set 1 PX 1", OK);
        sleep(Duration::from_millis(5));
        run(watcher, "WATCH expired-set", OK);
        run(other, "SET expired-set 1", OK);
        transaction(watcher, REFUSED);
    });
}

#[test]
fn several_keys() {
    on_two(|watcher, other| {
        for key in ["several-1", "several-2", "several-3"] {
            run(watcher, "WATCH several-1 several-2 several-3", OK);
            run(other, "SET several-4 1", OK);
            run(other, &format!("SET {key} 1"), OK);
            transaction(watcher, REFUSED);
        }
        run(watcher, "WATCH several-1 several-2 several-3", OK);
        run(other, "SET several-4 2", OK);
        transaction(watcher, PONG);
    });
}

#[test]
fn same_key_twice() {
    on_two(|watcher, other| {
        for reply in [REFUSED, PONG] {
            run(watcher, "WATCH twice twice", OK);
            run(watcher, "WATCH twice", OK);
            if reply == PONG {
                run(watcher, "UNWATCH", OK);
            }
            run(other, "SET twice 1", OK);
            transaction(watcher, reply);
        }
    });
}

#[test]
fn several_watch_in_a_row() {
    on_two(|watcher, other| {
        for key in ["row-1", "row-2", "row-3"] {
            run(watcher, "WATCH row-1", OK);
            run(watcher, "WATCH row-2", OK);
            run(watcher, "WATCH row-3", OK);
            run(other, &format!("SET {key} 1"), OK);
            transaction(watcher, REFUSED);
        }
    });
}

#[test]
fn watch_again_after_the_change() {
    on_two(|watcher, other| {
        run(watcher, "WATCH repeated", OK);
        run(other, "SET repeated 1", OK);
        run(watcher, "WATCH repeated", OK);
        run(watcher, "WATCH repeated-other", OK);
        transaction(watcher, REFUSED);
        run(watcher, "WATCH repeated", OK);
        transaction(watcher, PONG);
    });
}

#[test]
fn exec_ends_the_watching() {
    on_two(|watcher, other| {
        run(watcher, "WATCH exec-ends", OK);
        transaction(watcher, PONG);
        run(other, "SET exec-ends 1", OK);
        transaction(watcher, PONG);
        run(watcher, "WATCH exec-ends", OK);
        run(other, "SET exec-ends 2", OK);
        transaction(watcher, REFUSED);
        run(other, "SET exec-ends 3", OK);
        transaction(watcher, PONG);
    });
}

#[test]
fn failed_exec_ends_the_watching() {
    let steps: [Step; 3] = [("MULTI", OK), ("GET", GET_COUNT), ("EXEC", ABORTED)];
    check_end_of_watching("failed-exec", &steps, PONG);
}

#[test]
fn discard_ends_the_watching() {
    let steps: [Step; 3] = [("MULTI", OK), ("PING", QUEUED), ("DISCARD", OK)];
    check_end_of_watching("discard", &steps, PONG);
}

#[test]
fn unwatch_ends_the_watching() {
    check_end_of_watching("unwatch", &[("UNWATCH", OK)], PONG);
    check_end_of_watching("unwatch-small", &[("unwatch", OK)], PONG);
}

#[test]
fn commands_that_fail_do_not_end_the_watching() {
    let steps: [Step; 5] = [
        ("EXEC", NO_MULTI),
        ("DISCARD", DISCARD_NO_MULTI),
        ("UNWATCH one", UNWATCH_COUNT),
        ("MULTI one", MULTI_COUNT),
        ("WATCH", WATCH_COUNT),
    ];
    for (number, step) in steps.into_iter().enumerate() {
        check_end_of_watching(&format!("still-{number}"), &[step], REFUSED);
    }
}

#[test]
fn errors_inside_come_before_changes() {
    on_two(|watcher, other| {
        let steps: [Step; 5] = [
            ("GET", GET_COUNT),
            ("MULTI", NESTED),
            ("DISCARD one", DISCARD_COUNT),
            ("WATCH errors", WATCH_INSIDE),
            ("UNWATCH one", UNWATCH_COUNT),
        ];
        for (line, reply) in steps {
            run(watcher, "WATCH errors", OK);
            run(other, "SET errors 1", OK);
            run(watcher, "MULTI", OK);
            run(watcher, line, reply);
            run(watcher, "EXEC", ABORTED);
            transaction(watcher, PONG);
        }
    });
}

#[test]
fn watch_inside_multi() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "SET inside 1", QUEUED);
        run(connection, "WATCH inside", WATCH_INSIDE);
        run(connection, "SET inside 2", QUEUED);
        run(connection, "EXEC", ABORTED);
        run(connection, "GET inside", MISSING);
        run(connection, "MULTI", OK);
        run(connection, "WATCH inside", WATCH_INSIDE);
        run(connection, "DISCARD", OK);
        transaction(connection, PONG);
    });
}

#[test]
fn unwatch_inside_multi() {
    on_two(|watcher, other| {
        for changed in [false, true] {
            run(watcher, "WATCH unwatch-inside", OK);
            run(watcher, "MULTI", OK);
            run(watcher, "UNWATCH", QUEUED);
            run(watcher, "PING", QUEUED);
            if changed {
                run(other, "SET unwatch-inside 1", OK);
                run(watcher, "EXEC", REFUSED);
            } else {
                run(watcher, "EXEC", b"*2\r\n+OK\r\n+PONG\r\n");
            }
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "WATCH", WATCH_COUNT);
        run(connection, "watch", WATCH_COUNT);
        run(connection, "UNWATCH one", UNWATCH_COUNT);
        run(connection, "UNWATCH one two", UNWATCH_COUNT);
        run(connection, "UNWATCH", OK);
        for (line, reply) in [("WATCH", WATCH_COUNT), ("UNWATCH one", UNWATCH_COUNT)] {
            run(connection, "MULTI", OK);
            run(connection, line, reply);
            run(connection, "EXEC", ABORTED);
        }
        transaction(connection, PONG);
    });
}

#[test]
fn lower_case() {
    on_two(|watcher, other| {
        run(watcher, "watch small", OK);
        run(other, "set small 1", OK);
        transaction(watcher, REFUSED);
    });
}

#[test]
fn in_a_pipeline() {
    let lines = ["WATCH pipe", "SET pipe 1", "MULTI", "PING", "EXEC"];
    let again = ["WATCH pipe", "GET pipe", "MULTI", "INCR pipe", "EXEC"];
    let requests = [lines, again].concat();
    let requests: Vec<_> = requests
        .iter()
        .map(|line| request(&line.split(' ').map(str::as_bytes).collect::<Vec<_>>()))
        .collect();
    let replies =
        b"+OK\r\n+OK\r\n+OK\r\n+QUEUED\r\n*-1\r\n+OK\r\n$1\r\n1\r\n+OK\r\n+QUEUED\r\n*1\r\n:2\r\n";
    on_connection(|connection| exchange(connection, &requests.concat(), replies));
}

#[test]
fn binary_key() {
    let name = b"binary\0\r\n\xff";
    on_two(|watcher, other| {
        exchange(watcher, &request(&[b"WATCH", name]), OK);
        set(other, b"binary\0\r\n\xfe", b"1");
        transaction(watcher, PONG);
        exchange(watcher, &request(&[b"WATCH", name]), OK);
        set(other, name, b"1");
        transaction(watcher, REFUSED);
    });
}

#[test]
fn own_changes_inside_the_transaction() {
    on_connection(|connection| {
        run(connection, "WATCH own", OK);
        run(connection, "MULTI", OK);
        run(connection, "SET own 1", QUEUED);
        run(connection, "INCR own", QUEUED);
        run(connection, "EXEC", b"*2\r\n+OK\r\n:2\r\n");
    });
}

#[test]
fn changed_by_a_transaction() {
    on_two(|watcher, other| {
        run(watcher, "WATCH queued", OK);
        run(other, "WATCH queued", OK);
        run(other, "MULTI", OK);
        run(other, "SET queued 1", QUEUED);
        transaction(watcher, PONG);
        run(watcher, "WATCH queued", OK);
        run(other, "EXEC", b"*1\r\n+OK\r\n");
        transaction(watcher, REFUSED);

        run(watcher, "WATCH queued", OK);
        run(other, "MULTI", OK);
        run(other, "SET queued 2", QUEUED);
        run(other, "DISCARD", OK);
        transaction(watcher, PONG);
    });
}

#[test]
fn many_keys() {
    on_two(|watcher, other| {
        let keys: Vec<_> = (0..MANY).map(|number| key("many", number)).collect();
        let mut all: Vec<&[u8]> = vec![b"WATCH"];
        all.extend(keys.iter().map(Vec::as_slice));
        let one_by_one: Vec<_> = keys.iter().map(|key| request(&[b"WATCH", key])).collect();
        for number in [0, MANY / 2, MANY - 1] {
            exchange(watcher, &request(&all), OK);
            set(other, &keys[number], b"1");
            transaction(watcher, REFUSED);
        }
        exchange(watcher, &one_by_one.concat(), &OK.repeat(MANY));
        set(other, &keys[MANY - 1], b"1");
        transaction(watcher, REFUSED);
        exchange(watcher, &request(&all), OK);
        transaction(watcher, PONG);
    });
}

#[test]
fn many_watchers_of_one_key() {
    on_connections(50, |connections| {
        for connection in connections.iter_mut() {
            run(connection, "WATCH shared", OK);
        }
        run(&mut connections[0], "UNWATCH", OK);
        run(&mut connections[0], "SET shared 1", OK);
        transaction(&mut connections[0], PONG);
        for connection in &mut connections[1..] {
            transaction(connection, REFUSED);
        }
    });
}

#[test]
fn closed_while_watching() {
    on_two(|watcher, other| {
        run(watcher, "WATCH closed", OK);
        for _ in 0..20 {
            then_disconnect(|connection| run(connection, "WATCH closed closed-too", OK));
            then_disconnect(|connection| {
                run(connection, "WATCH closed", OK);
                run(connection, "MULTI", OK);
                run(connection, "SET closed inside", QUEUED);
            });
            then_reset(|connection| connection.send(&request(&[b"WATCH", b"closed"])));
        }
        run(other, "GET closed", MISSING);
        transaction(watcher, PONG);
        run(watcher, "WATCH closed", OK);
        run(other, "SET closed 1", OK);
        transaction(watcher, REFUSED);
        run(other, "GET closed", b"$1\r\n1\r\n");
    });
}
