use support::{OK, array, check, exchange, on_connection, request, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_KEYS: &[u8] = b"-ERR The command has no key arguments\r\n";
const UNKNOWN: &[u8] = b"-ERR Invalid command specified\r\n";
const WRONG_NUMBER: &[u8] = b"-ERR Invalid number of arguments specified for command\r\n";
const WRONG_COUNT: &[u8] = b"-ERR Invalid arguments specified for command\r\n";
const NO_COMMAND: &[u8] = b"-ERR wrong number of arguments for 'command|getkeys' command\r\n";

fn check_keys(cases: &[(&str, &str)]) {
    on_connection(|connection| {
        for (line, keys) in cases {
            println!("{line}");
            let keys: Vec<_> = keys.split(' ').collect();
            run(
                connection,
                &format!("COMMAND GETKEYS {line}"),
                &array(&keys),
            );
        }
    });
}

fn check_errors(error: &[u8], lines: &[&str]) {
    on_connection(|connection| {
        for line in lines {
            println!("{line}");
            run(connection, &format!("COMMAND GETKEYS {line}"), error);
        }
    });
}

#[test]
fn one_key() {
    check_keys(&[
        ("GET a", "a"),
        ("SET a 1", "a"),
        ("set a 1", "a"),
        ("SET a 1 EX 10 NX", "a"),
        ("SET a 1 nonsense", "a"),
        ("SORT_RO a BY w_*", "a"),
        ("SORT_RO a STORE b", "a"),
        ("GEORADIUS_RO a 1 2 3 km STORE b", "a"),
    ]);
}

#[test]
fn two_keys() {
    check_keys(&[
        ("RENAME a b", "a b"),
        ("SMOVE a b member", "a b"),
        ("COPY a b DB 1", "a b"),
        ("LCS a b LEN", "a b"),
        ("GEOSEARCHSTORE a b FROMMEMBER m BYRADIUS 1 km", "a b"),
    ]);
}

#[test]
fn many_keys() {
    check_keys(&[
        ("DEL a", "a"),
        ("DEL a b a", "a b a"),
        ("MGET a b", "a b"),
        ("WATCH a b", "a b"),
        ("PFCOUNT a b", "a b"),
        ("PFMERGE a", "a"),
        ("PFMERGE a b c", "a b c"),
        ("BITOP AND a b c", "a b c"),
        ("BITOP nonsense a b", "a b"),
        ("BLPOP a b 0", "a b"),
        ("BLPOP a b nonsense", "a b"),
    ]);
}

#[test]
fn keys_with_values() {
    check_keys(&[
        ("MSET a 1 b 2", "a b"),
        ("MSET a 1 b", "a b"),
        ("MSETNX a 1 b 2", "a b"),
        ("MSETEX 2 a 1 b 2 EX 10", "a b"),
        ("MSETEX 2 a 1 b", "a b"),
    ]);
}

#[test]
fn counted_keys() {
    check_keys(&[
        ("LMPOP 2 a b LEFT", "a b"),
        ("LMPOP 1 a b LEFT", "a"),
        ("BLMPOP 0 2 a b LEFT", "a b"),
        ("BLMPOP 0 3 a b LEFT", "a b LEFT"),
        ("BZMPOP 0 2 a b MIN COUNT 2", "a b"),
        ("SINTERCARD 2 a b LIMIT 1", "a b"),
        ("ZINTER 2 a b WITHSCORES", "a b"),
        ("ZINTERCARD 2 a b LIMIT 1", "a b"),
        ("ZDIFFSTORE a 1 b", "a b"),
        ("ZUNIONSTORE a 2 b c", "a b c"),
        ("ZUNIONSTORE a 2 b c WEIGHTS 1 2", "a b c"),
    ]);
}

#[test]
fn wrong_counts() {
    check_errors(
        WRONG_COUNT,
        &[
            "LMPOP 0 a b LEFT",
            "LMPOP -1 a b LEFT",
            "LMPOP text a b LEFT",
            "LMPOP 9 a b LEFT",
            "BLMPOP 0 5 a b LEFT",
            "ZUNIONSTORE a 0 b c",
            "ZUNIONSTORE a 3 b c",
            "MSETEX 0 a 1 b",
            "MSETEX 3 a 1 b 2",
        ],
    );
}

#[test]
fn keys_of_sort() {
    check_keys(&[
        ("SORT a", "a"),
        ("SORT a STORE b", "a b"),
        ("SORT a BY w_* GET x_* LIMIT 0 1 DESC store b", "a b"),
        ("SORT a STORE b STORE c", "a c"),
        ("SORT a STORE", "a"),
        ("SORT a BY store GET x STORE b", "a b"),
        ("SORT a GET STORE STORE b", "a b"),
        ("SORT store STORE store", "store store"),
    ]);
}

#[test]
fn keys_of_georadius() {
    check_keys(&[
        ("GEORADIUS a 1 2 3 km", "a"),
        ("GEORADIUS a 1 2 3 km STORE b", "a b"),
        ("GEORADIUS a 1 2 3 km COUNT 1 store b", "a b"),
        ("GEORADIUS a 1 2 3 km STOREDIST b", "a b"),
        ("GEORADIUS a 1 2 3 km STORE b STOREDIST c", "a c"),
        ("GEORADIUS a 1 2 3 km STORE", "a"),
        ("GEORADIUSBYMEMBER a m 3 km STORE b", "a b"),
    ]);
}

#[test]
fn keys_of_georadius_named_store() {
    check_keys(&[
        ("GEORADIUS store 1 2 3 km", "store"),
        ("GEORADIUS store 1 2 3 km STORE store", "store store"),
        ("GEORADIUS a 1 2 3 km STORE store", "a store"),
        ("GEORADIUS a 1 2 3 km STORE store b", "a store"),
        ("GEORADIUSBYMEMBER a store 3 km", "a"),
        ("GEORADIUSBYMEMBER a store 3 km STORE b", "a b"),
    ]);
}

#[test]
fn keys_after_a_subcommand() {
    check_keys(&[
        ("OBJECT ENCODING a", "a"),
        ("object encoding a", "a"),
        ("MEMORY USAGE a", "a"),
        ("MEMORY USAGE a SAMPLES 5", "a"),
    ]);
}

#[test]
fn commands_without_keys() {
    check_errors(
        NO_KEYS,
        &[
            "PING",
            "PING a b c",
            "MULTI",
            "DBSIZE text",
            "KEYS a*",
            "SCAN 0",
            "FLUSHALL",
            "PUBLISH a b",
            "SUBSCRIBE a",
            "CONFIG GET save",
            "CLUSTER KEYSLOT a",
            "COMMAND GETKEYS GET a",
            "OBJECT",
            "OBJECT HELP",
        ],
    );
}

#[test]
fn unknown_commands_and_wrong_numbers_of_words() {
    check_errors(UNKNOWN, &["NOPE", "NOPE a", "", "OBJECT NOPE a"]);
    check_errors(
        WRONG_NUMBER,
        &["GET", "GET a b", "SET a", "OBJECT ENCODING"],
    );
    check(&[
        ("COMMAND GETKEYS", NO_COMMAND),
        ("MULTI", OK),
        ("command getkeys", NO_COMMAND),
        ("EXEC", ABORTED),
    ]);
}

#[test]
fn empty_and_binary_keys() {
    on_connection(|connection| {
        let keys: [&[u8]; 3] = [b"", b"\0\r\n", b"\xff"];
        let words = [&[b"COMMAND".as_slice(), b"GETKEYS", b"MGET"], &keys[..]].concat();
        exchange(connection, &request(&words), &array(&keys));
    });
}

#[test]
fn getkeys_inside_a_transaction() {
    let replies = [b"*3\r\n", array(&["a"]).as_slice(), NO_KEYS, UNKNOWN].concat();
    check(&[
        ("MULTI", OK),
        ("COMMAND GETKEYS GET a", QUEUED),
        ("COMMAND GETKEYS PING", QUEUED),
        ("COMMAND GETKEYS NOPE a", QUEUED),
        ("EXEC", &replies),
    ]);
}
