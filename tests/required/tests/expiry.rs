use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, bulk, exchange, get, on_connection, request, set};

const LIMIT: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(5);
const PONG: &[u8] = b"+PONG\r\n";
const NULL: &[u8] = b"_\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NO_KEY: &[u8] = b":-2\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const SET_TIME: &[u8] = b"-ERR invalid expire time in 'set' command\r\n";
const EXPIRE_TIME: &[u8] = b"-ERR invalid expire time in 'expire' command\r\n";
const EXPIRE_COUNT: &[u8] = b"-ERR wrong number of arguments for 'expire' command\r\n";
const TTL_COUNT: &[u8] = b"-ERR wrong number of arguments for 'ttl' command\r\n";

const BAD_NUMBERS: [&str; 13] = [
    "abc",
    "",
    "1.5",
    "1e3",
    "0x10",
    "+10",
    "010",
    "-0",
    "10s",
    "10\n",
    "\t10",
    "9223372036854775808",
    "-9223372036854775809",
];

fn send(connection: &mut Connection, command: &str) {
    let arguments: Vec<_> = command.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&arguments));
}

fn run(connection: &mut Connection, command: &str, reply: &[u8]) {
    send(connection, command);
    connection.expect_reply(reply);
}

fn ttl(connection: &mut Connection, key: &str) -> i64 {
    send(connection, &format!("TTL {key}"));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    match reply.trim_end().strip_prefix(':').map(str::parse) {
        Some(Ok(seconds)) => seconds,
        _ => panic!("TTL was answered {reply:?}"),
    }
}

fn check_ttl(connection: &mut Connection, key: &str, seconds: i64) {
    let left = ttl(connection, key);
    assert!(
        (seconds - 100..=seconds).contains(&left),
        "{key} has {left} seconds left of {seconds}"
    );
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let start = Instant::now();
    while ttl(connection, key) != -2 {
        assert!(start.elapsed() < LIMIT, "{key} does not expire");
        sleep(PAUSE);
    }
}

fn let_time_pass(connection: &mut Connection, key: &str) {
    let later = format!("{key}-later");
    run(connection, &format!("SET {later} value PX 60"), OK);
    wait_until_gone(connection, &later);
}

fn expired(connection: &mut Connection, key: &str) {
    run(connection, &format!("SET {key} old PX 50"), OK);
    let_time_pass(connection, key);
}

fn check_lifetime(key: &str, commands: &[(&str, &[u8])], least: Duration) {
    on_connection(|connection| {
        let start = Instant::now();
        for (command, reply) in commands {
            run(connection, command, reply);
        }
        wait_until_gone(connection, key);
        let lifetime = start.elapsed();
        assert!(lifetime >= least, "{key} was gone after {lifetime:?}");
        get(connection, key.as_bytes(), MISSING);
    });
}

fn check_set(connection: &mut Connection, options: &str, on_missing: bool, on_present: bool) {
    let key = format!("set-{}", options.replace(' ', "-"));
    let command = format!("SET {key} new {options}");
    if on_missing {
        run(connection, &command, OK);
        get(connection, key.as_bytes(), &bulk(b"new"));
        check_ttl(connection, &key, 1000);
    } else {
        run(connection, &command, MISSING);
        run(connection, &format!("TTL {key}"), NO_KEY);
    }
    set(connection, key.as_bytes(), b"old");
    if on_present {
        run(connection, &command, OK);
        get(connection, key.as_bytes(), &bulk(b"new"));
        check_ttl(connection, &key, 1000);
    } else {
        run(connection, &command, MISSING);
        get(connection, key.as_bytes(), &bulk(b"old"));
        run(connection, &format!("TTL {key}"), NO_EXPIRY);
    }
}

fn check_refused(connection: &mut Connection, key: &str, command: &str, error: &[u8]) {
    run(connection, command, error);
    run(connection, &format!("TTL {key}"), NO_KEY);
    run(connection, &format!("SET {key} old EX 1000"), OK);
    run(connection, command, error);
    get(connection, key.as_bytes(), &bulk(b"old"));
    check_ttl(connection, key, 1000);
}

fn check_set_refused(connection: &mut Connection, options: &str, error: &[u8]) {
    let key = format!("refused-{}", options.replace(' ', "-"));
    check_refused(connection, &key, &format!("SET {key} new {options}"), error);
}

fn check_expire_refused(connection: &mut Connection, arguments: &str, error: &[u8]) {
    let key = format!("expire-{}", arguments.replace(' ', "-"));
    check_refused(
        connection,
        &key,
        &format!("EXPIRE {key} {arguments}"),
        error,
    );
}

fn hello_3(connection: &mut Connection) {
    send(connection, "HELLO 3");
    send(connection, "PING");
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn set_with_time() {
    on_connection(|connection| {
        for options in ["EX 1000", "ex 1000", "eX 1000", "PX 1000000", "px 1000000"] {
            check_set(connection, options, true, true);
        }
    });
}

#[test]
fn set_with_time_and_nx() {
    on_connection(|connection| {
        for options in [
            "EX 1000 NX",
            "NX EX 1000",
            "PX 1000000 NX",
            "NX PX 1000000",
            "ex 1000 nx",
            "nx px 1000000",
            "Nx Ex 1000",
        ] {
            check_set(connection, options, true, false);
        }
    });
}

#[test]
fn set_with_time_and_xx() {
    on_connection(|connection| {
        for options in [
            "EX 1000 XX",
            "XX EX 1000",
            "PX 1000000 XX",
            "XX PX 1000000",
            "ex 1000 xx",
            "xx px 1000000",
            "Xx Px 1000000",
        ] {
            check_set(connection, options, false, true);
        }
    });
}

#[test]
fn set_with_nx() {
    on_connection(|connection| {
        run(connection, "SET nx first NX", OK);
        run(connection, "SET nx second NX", MISSING);
        run(connection, "SET nx second nx", MISSING);
        get(connection, b"nx", &bulk(b"first"));
        run(connection, "TTL nx", NO_EXPIRY);
    });
}

#[test]
fn set_with_xx() {
    on_connection(|connection| {
        run(connection, "SET xx first XX", MISSING);
        get(connection, b"xx", MISSING);
        set(connection, b"xx", b"first");
        run(connection, "SET xx second XX", OK);
        get(connection, b"xx", &bulk(b"second"));
        run(connection, "SET xx third xx", OK);
        get(connection, b"xx", &bulk(b"third"));
        run(connection, "TTL xx", NO_EXPIRY);
    });
}

#[test]
fn set_with_repeated_condition() {
    on_connection(|connection| {
        check_set(connection, "NX NX EX 1000", true, false);
        check_set(connection, "XX EX 1000 xx", false, true);
    });
}

#[test]
fn set_with_repeated_time_takes_the_last() {
    on_connection(|connection| {
        check_set(connection, "EX 5000 EX 1000", true, true);
        check_set(connection, "PX 5000000 px 1000000", true, true);
        check_set(connection, "EX abc EX 1000", true, true);
        check_set(connection, "EX 0 EX 1000", true, true);
        check_set_refused(connection, "EX 1000 EX 0", SET_TIME);
    });
}

#[test]
fn set_with_large_time() {
    on_connection(|connection| {
        run(connection, "SET large-ex value EX 1000000000000", OK);
        check_ttl(connection, "large-ex", 1000000000000);
        run(connection, "SET large-px value PX 1000000000000000", OK);
        check_ttl(connection, "large-px", 1000000000000);
    });
}

#[test]
fn set_with_conflicting_options() {
    on_connection(|connection| {
        for options in [
            "NX XX",
            "XX NX",
            "nx xx",
            "EX 10 PX 10",
            "PX 10 EX 10",
            "NX EX 10 XX",
            "EX 10 NX PX 10",
        ] {
            check_set_refused(connection, options, SYNTAX);
        }
    });
}

#[test]
fn set_without_the_time() {
    on_connection(|connection| {
        for options in ["EX", "PX", "ex", "NX EX", "XX PX", "EX 10 EX", "EX 10 PX"] {
            check_set_refused(connection, options, SYNTAX);
        }
    });
}

#[test]
fn set_with_an_option_as_the_time() {
    on_connection(|connection| {
        check_set_refused(connection, "EX NX", NOT_A_NUMBER);
        check_set_refused(connection, "PX XX", NOT_A_NUMBER);
        check_set_refused(connection, "EX PX 10", SYNTAX);
    });
}

#[test]
fn set_with_unknown_option() {
    on_connection(|connection| {
        for options in ["EX 10 extra", "extra EX 10", "NX extra", "10 EX"] {
            check_set_refused(connection, options, SYNTAX);
        }
    });
}

#[test]
fn set_with_zero_or_negative_time() {
    on_connection(|connection| {
        for time in ["0", "-1", "-1000", "-9223372036854775808"] {
            check_set_refused(connection, &format!("EX {time}"), SET_TIME);
            check_set_refused(connection, &format!("PX {time}"), SET_TIME);
        }
    });
}

#[test]
fn set_with_bad_number() {
    on_connection(|connection| {
        for time in BAD_NUMBERS {
            check_set_refused(connection, &format!("EX {time}"), NOT_A_NUMBER);
            check_set_refused(connection, &format!("PX {time}"), NOT_A_NUMBER);
        }
    });
}

#[test]
fn set_with_too_large_time() {
    on_connection(|connection| {
        for options in [
            "EX 9223372036854775807",
            "EX 9223372036854776",
            "EX 9223372036854775",
            "PX 9223372036854775807",
        ] {
            check_set_refused(connection, options, SET_TIME);
        }
    });
}

#[test]
fn set_refuses_bad_options_before_bad_times() {
    on_connection(|connection| {
        check_set_refused(connection, "EX abc extra", SYNTAX);
        check_set_refused(connection, "EX 0 NX XX", SYNTAX);
    });
}

#[test]
fn set_refuses_bad_times_before_conditions() {
    on_connection(|connection| {
        for condition in ["NX", "XX"] {
            check_set_refused(connection, &format!("{condition} EX 0"), SET_TIME);
            check_set_refused(connection, &format!("{condition} PX abc"), NOT_A_NUMBER);
        }
    });
}

#[test]
fn set_not_done_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET not-done old EX 1000", OK);
        run(connection, "SET not-done new NX", MISSING);
        run(connection, "SET not-done new NX EX 5000", MISSING);
        get(connection, b"not-done", &bulk(b"old"));
        check_ttl(connection, "not-done", 1000);
    });
}

#[test]
fn expire_present_key() {
    on_connection(|connection| {
        set(connection, b"present", b"value");
        run(connection, "EXPIRE present 1000", ONE);
        check_ttl(connection, "present", 1000);
        run(connection, "EXPIRE present 5000", ONE);
        check_ttl(connection, "present", 5000);
        run(connection, "expire present 1000", ONE);
        check_ttl(connection, "present", 1000);
        run(connection, "ExPiRe present 1000000000000", ONE);
        check_ttl(connection, "present", 1000000000000);
        get(connection, b"present", &bulk(b"value"));
    });
}

#[test]
fn expire_missing_key() {
    on_connection(|connection| {
        for time in ["1000", "0", "-1"] {
            run(connection, &format!("EXPIRE missing {time}"), ZERO);
        }
        run(connection, "TTL missing", NO_KEY);
        set(connection, b"missing", b"value");
        run(connection, "TTL missing", NO_EXPIRY);
    });
}

#[test]
fn expire_with_zero_or_negative_time() {
    on_connection(|connection| {
        for time in ["0", "-1", "-1000", "-9223372036854775"] {
            run(connection, "SET at-once value EX 1000", OK);
            run(connection, &format!("EXPIRE at-once {time}"), ONE);
            get(connection, b"at-once", MISSING);
            run(connection, "TTL at-once", NO_KEY);
            run(connection, "DEL at-once", ZERO);
        }
        set(connection, b"at-once", b"value");
        run(connection, "TTL at-once", NO_EXPIRY);
    });
}

#[test]
fn expire_with_bad_number() {
    on_connection(|connection| {
        for time in BAD_NUMBERS {
            check_expire_refused(connection, time, NOT_A_NUMBER);
        }
    });
}

#[test]
fn expire_with_time_out_of_range() {
    on_connection(|connection| {
        for time in [
            "9223372036854775807",
            "9223372036854776",
            "9223372036854775",
            "-9223372036854776",
            "-9223372036854775808",
        ] {
            check_expire_refused(connection, time, EXPIRE_TIME);
        }
    });
}

#[test]
fn expire_with_wrong_count() {
    on_connection(|connection| {
        check_refused(connection, "no-key", "EXPIRE", EXPIRE_COUNT);
        check_refused(connection, "no-time", "EXPIRE no-time", EXPIRE_COUNT);
        check_refused(
            connection,
            "no-time-lower",
            "expire no-time-lower",
            EXPIRE_COUNT,
        );
    });
}

#[test]
fn expire_with_unknown_option() {
    on_connection(|connection| {
        check_expire_refused(connection, "10 extra", b"-ERR Unsupported option extra\r\n");
        check_expire_refused(connection, "10 20 30", b"-ERR Unsupported option 20\r\n");
        check_expire_refused(
            connection,
            "abc extra",
            b"-ERR Unsupported option extra\r\n",
        );
    });
}

#[test]
fn ttl_of_each_kind_of_key() {
    on_connection(|connection| {
        run(connection, "TTL kind", NO_KEY);
        set(connection, b"kind", b"value");
        run(connection, "TTL kind", NO_EXPIRY);
        run(connection, "ttl kind", NO_EXPIRY);
        run(connection, "SET kind value EX 1000", OK);
        check_ttl(connection, "kind", 1000);
        run(connection, "DEL kind", ONE);
        run(connection, "TtL kind", NO_KEY);
    });
}

#[test]
fn ttl_with_wrong_count() {
    on_connection(|connection| {
        run(connection, "TTL", TTL_COUNT);
        run(connection, "TTL count-1 count-2", TTL_COUNT);
        run(connection, "ttl", TTL_COUNT);
    });
}

#[test]
fn lifetime_with_px() {
    check_lifetime(
        "life-px",
        &[("SET life-px value PX 300", OK)],
        Duration::from_millis(290),
    );
}

#[test]
fn lifetime_with_ex() {
    check_lifetime(
        "life-ex",
        &[("SET life-ex value EX 1", OK)],
        Duration::from_millis(990),
    );
}

#[test]
fn lifetime_with_expire() {
    check_lifetime(
        "life-expire",
        &[
            ("SET life-expire value EX 1000", OK),
            ("EXPIRE life-expire 1", ONE),
        ],
        Duration::from_millis(990),
    );
}

#[test]
fn get_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-get");
        get(connection, b"expired-get", MISSING);
    });
}

#[test]
fn del_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-del");
        run(connection, "DEL expired-del", ZERO);
    });
}

#[test]
fn del_expired_and_present_keys() {
    on_connection(|connection| {
        set(connection, b"expired-del-present", b"value");
        expired(connection, "expired-del-2");
        run(connection, "DEL expired-del-2 expired-del-present", ONE);
    });
}

#[test]
fn ttl_of_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-ttl");
        run(connection, "TTL expired-ttl", NO_KEY);
    });
}

#[test]
fn expire_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-expire");
        run(connection, "EXPIRE expired-expire 1000", ZERO);
        get(connection, b"expired-expire", MISSING);
    });
}

#[test]
fn set_with_nx_on_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-nx");
        run(connection, "SET expired-nx new NX", OK);
        get(connection, b"expired-nx", &bulk(b"new"));
        run(connection, "TTL expired-nx", NO_EXPIRY);
    });
}

#[test]
fn set_with_xx_on_expired_key() {
    on_connection(|connection| {
        expired(connection, "expired-xx");
        run(connection, "SET expired-xx new XX", MISSING);
        get(connection, b"expired-xx", MISSING);
    });
}

#[test]
fn expired_on_another_connection() {
    on_connection(|second| {
        on_connection(|first| expired(first, "expired-other"));
        get(second, b"expired-other", MISSING);
    });
}

#[test]
fn plain_set_removes_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET plain old PX 50", OK);
        set(connection, b"plain", b"new");
        run(connection, "TTL plain", NO_EXPIRY);
        let_time_pass(connection, "plain");
        get(connection, b"plain", &bulk(b"new"));
    });
}

#[test]
fn set_with_xx_removes_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET plain-xx old EX 1000", OK);
        run(connection, "SET plain-xx new XX", OK);
        run(connection, "TTL plain-xx", NO_EXPIRY);
    });
}

#[test]
fn set_with_time_replaces_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET replaced old PX 50", OK);
        run(connection, "SET replaced new EX 1000", OK);
        let_time_pass(connection, "replaced");
        get(connection, b"replaced", &bulk(b"new"));
        check_ttl(connection, "replaced", 1000);
    });
}

#[test]
fn del_removes_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET deleted old EX 1000", OK);
        run(connection, "DEL deleted", ONE);
        run(connection, "TTL deleted", NO_KEY);
        set(connection, b"deleted", b"new");
        run(connection, "TTL deleted", NO_EXPIRY);
    });
}

#[test]
fn set_after_del_outlives_the_old_expiry() {
    on_connection(|connection| {
        run(connection, "SET outlives old PX 50", OK);
        send(connection, "DEL outlives");
        connection.receive_exactly(ONE.len());
        set(connection, b"outlives", b"new");
        let_time_pass(connection, "outlives");
        get(connection, b"outlives", &bulk(b"new"));
        run(connection, "TTL outlives", NO_EXPIRY);
    });
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "SET hello value XX EX 1000", NULL);
        run(connection, "SET hello value NX EX 1000", OK);
        run(connection, "SET hello value NX", NULL);
        check_ttl(connection, "hello", 1000);
        run(connection, "EXPIRE hello 1000", ONE);
        run(connection, "EXPIRE hello-none 1000", ZERO);
        run(connection, "TTL hello-none", NO_KEY);
        run(connection, "SET hello value EX 0", SET_TIME);
        expired(connection, "hello");
        exchange(connection, &request(&[b"GET", b"hello"]), NULL);
        run(connection, "TTL hello", NO_KEY);
    });
}
