use support::{Connection, OK, bulk, check, exchange, on_connection, request, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const NO_KEYS: &[u8] = b"-ERR The command has no key arguments\r\n";
const UNKNOWN: &[u8] = b"-ERR Invalid command specified\r\n";
const WRONG_NUMBER: &[u8] = b"-ERR Invalid number of arguments specified for command\r\n";
const WRONG_COUNT: &[u8] = b"-ERR Invalid arguments specified for command\r\n";
const NO_COMMAND: &[u8] =
    b"-ERR wrong number of arguments for 'command|getkeysandflags' command\r\n";

fn keys_with_flags(text: &str, set: char) -> Vec<u8> {
    let keys: Vec<_> = text.split_whitespace().collect();
    let mut reply = format!("*{}\r\n", keys.len()).into_bytes();
    for key in keys {
        let (name, flags) = key.split_once('=').unwrap();
        let flags: Vec<_> = flags.split('+').collect();
        reply.extend(b"*2\r\n");
        reply.extend(bulk(name.as_bytes()));
        reply.extend(format!("{set}{}\r\n", flags.len()).bytes());
        reply.extend(
            flags
                .iter()
                .flat_map(|flag| format!("+{flag}\r\n").into_bytes()),
        );
    }
    reply
}

fn ask(connection: &mut Connection, line: &str, reply: &[u8]) {
    println!("{line}");
    run(
        connection,
        &format!("COMMAND GETKEYSANDFLAGS {line}"),
        reply,
    );
}

fn check_keys(cases: &[(&str, &str)]) {
    on_connection(|connection| {
        for (line, keys) in cases {
            ask(connection, line, &keys_with_flags(keys, '*'));
        }
    });
}

fn check_errors(error: &[u8], lines: &[&str]) {
    on_connection(|connection| {
        for line in lines {
            ask(connection, line, error);
        }
    });
}

#[test]
fn one_key() {
    check_keys(&[
        ("GET a", "a=RO+access"),
        ("get a", "a=RO+access"),
        ("TYPE a", "a=RO"),
        ("APPEND a 1", "a=RW+insert"),
        ("GETDEL a", "a=RW+access+delete"),
        ("DELIFEQ a 1", "a=RM+delete"),
        ("GETEX a", "a=RW+access+update"),
        ("GETEX a EX 10", "a=RW+access+update"),
        ("GETEX a PERSIST", "a=RW+access+update"),
        ("XADD a MAXLEN 1 * f v", "a=RW+update"),
        ("MOVE a 1", "a=RW+access+update"),
    ]);
}

#[test]
fn two_keys() {
    check_keys(&[
        ("LMOVE a b LEFT RIGHT", "a=RW+access+delete b=RW+insert"),
        ("BRPOPLPUSH a b 0", "a=RW+access+delete b=RW+insert"),
        ("RENAME a b", "a=RW+access+delete b=OW+update"),
        ("RENAMENX a b", "a=RW+access+delete b=OW+insert"),
        ("COPY a a", "a=RO+access a=OW+update"),
        ("LCS a b", "a=RO+access b=RO+access"),
        ("ZRANGESTORE a b 0 1", "a=OW+update b=RO+access"),
        (
            "GEOSEARCHSTORE a b FROMMEMBER m BYRADIUS 1 km",
            "a=OW+update b=RO+access",
        ),
    ]);
}

#[test]
fn many_keys() {
    check_keys(&[
        ("DEL a b", "a=RM+delete b=RM+delete"),
        ("TOUCH a b", "a=RO b=RO"),
        ("MSET a 1 b 2", "a=OW+update b=OW+update"),
        ("MSETNX a 1 b 2", "a=OW+insert b=OW+insert"),
        ("MSETEX 2 a 1 b 2 EX 10", "a=OW+update b=OW+update"),
        ("PFMERGE a", "a=RW+access+insert"),
        (
            "PFMERGE a b c",
            "a=RW+access+insert b=RO+access c=RO+access",
        ),
        ("PFCOUNT a b", "a=RW+access b=RW+access"),
        ("BITOP AND a b c", "a=OW+update b=RO+access c=RO+access"),
        ("BLPOP a b 0", "a=RW+access+delete b=RW+access+delete"),
        ("SDIFFSTORE a b c", "a=OW+update b=RO+access c=RO+access"),
    ]);
}

#[test]
fn counted_keys() {
    check_keys(&[
        ("ZUNION 2 a b", "a=RO+access b=RO+access"),
        ("ZUNIONSTORE a 2 b c", "a=OW+update b=RO+access c=RO+access"),
        (
            "ZUNIONSTORE a 2 b c WEIGHTS 1 2",
            "a=OW+update b=RO+access c=RO+access",
        ),
        ("LMPOP 2 a b LEFT", "a=RW+access+delete b=RW+access+delete"),
        ("BZMPOP 0 1 a MIN", "a=RW+access+delete"),
    ]);
}

#[test]
fn keys_of_scripts() {
    check_keys(&[
        ("EVAL x 2 a b c", "a=RW+access+update b=RW+access+update"),
        ("EVALSHA x 1 a", "a=RW+access+update"),
        ("FCALL x 1 a", "a=RW+access+update"),
        ("EVAL_RO x 1 a", "a=RO+access"),
        ("FCALL_RO x 1 a", "a=RO+access"),
        ("EVAL x 0", ""),
        ("EVAL x 9 a", ""),
        ("EVAL x nope a", ""),
    ]);
}

#[test]
fn keys_of_streams() {
    check_keys(&[
        ("XREAD COUNT 1 STREAMS a b 0 0", "a=RO+access b=RO+access"),
        (
            "XREADGROUP GROUP g c NOACK STREAMS a b > >",
            "a=RO+access b=RO+access",
        ),
    ]);
}

#[test]
fn keys_after_a_subcommand() {
    check_keys(&[
        ("OBJECT ENCODING a", "a=RO"),
        ("MEMORY USAGE a", "a=RO"),
        ("XGROUP CREATE a g 0", "a=RW+insert"),
        ("xgroup destroy a g", "a=RW+delete"),
        ("XGROUP SETID a g 0", "a=RW+update"),
        ("XINFO STREAM a", "a=RO+access"),
    ]);
}

#[test]
fn set_with_and_without_get() {
    check_keys(&[
        ("SET a 1", "a=OW+update"),
        ("SET a 1 NX EX 10", "a=OW+update"),
        ("SET a 1 IFEQ 2", "a=OW+update"),
        ("SET a 1 nonsense", "a=OW+update"),
        ("SET get GET", "get=OW+update"),
        ("SET a 1 GET", "a=RW+access+update"),
        ("SET a 1 EX 10 get", "a=RW+access+update"),
        ("SET a 1 IFEQ GET", "a=RW+access+update"),
    ]);
}

#[test]
fn bitfield_that_reads() {
    check_keys(&[
        ("BITFIELD a", "a=RO+access"),
        ("BITFIELD a get u8 0 GET u4 1", "a=RO+access"),
        ("BITFIELD a OVERFLOW SAT GET u8 0", "a=RO+access"),
        ("BITFIELD a GET SET 0", "a=RO+access"),
        ("BITFIELD_RO a GET u8 0", "a=RO+access"),
    ]);
}

#[test]
fn bitfield_that_writes() {
    check_keys(&[
        ("BITFIELD a SET u8 0 1", "a=RW+access+update"),
        ("BITFIELD a GET u8 0 INCRBY u8 0 1", "a=RW+access+update"),
        ("BITFIELD a nonsense", "a=RW+access+update"),
        ("BITFIELD a GET u8", "a=RW+access+update"),
        ("BITFIELD a OVERFLOW", "a=RW+access+update"),
    ]);
}

#[test]
fn keys_of_sort_and_georadius() {
    check_keys(&[
        ("SORT a", "a=RO+access"),
        ("SORT_RO a STORE b", "a=RO+access"),
        ("SORT a BY w GET x STORE b", "a=RO+access b=OW+update"),
        ("SORT a STORE b STORE c", "a=RO+access c=OW+update"),
        ("GEORADIUS a 1 2 3 km", "a=RO+access"),
        (
            "GEORADIUS a 1 2 3 km STORE b STOREDIST c",
            "a=RO+access c=OW+update",
        ),
        (
            "GEORADIUSBYMEMBER a m 3 km STORE b",
            "a=RO+access b=OW+update",
        ),
    ]);
}

#[test]
fn keys_of_migrate() {
    let both = "a=RW+access+delete b=RW+access+delete";
    check_keys(&[
        ("MIGRATE h 1 a 0 100", "a=RW+access+delete"),
        ("MIGRATE h 1  0 100", "=RW+access+delete"),
        ("MIGRATE h 1  0 100 KEYS a b", both),
        ("MIGRATE h 1  0 100 COPY AUTH p KEYS a b", both),
    ]);
}

#[test]
fn conditions_of_exec() {
    check_keys(&[
        ("EXEC", ""),
        ("EXEC IFEQ a 1", "a=RO+access"),
        ("EXEC NX a IFNE b 1", "a=RO+access b=RO+access"),
        ("EXEC IFEQ a", ""),
    ]);
}

#[test]
fn commands_without_keys() {
    check_errors(
        NO_KEYS,
        &[
            "PING a",
            "SCAN 0",
            "FLUSHALL",
            "CONFIG GET save",
            "CLUSTER KEYSLOT a",
            "CLUSTERSCAN 0",
            "SPUBLISH a b",
            "SSUBSCRIBE a",
            "COMMAND GETKEYSANDFLAGS GET a",
            "OBJECT HELP",
        ],
    );
}

#[test]
fn wrong_requests() {
    check_errors(UNKNOWN, &["NOPE", "NOPE a", "", "OBJECT NOPE a"]);
    check_errors(
        WRONG_NUMBER,
        &[
            "GET",
            "GET a b",
            "SET a",
            "OBJECT ENCODING",
            "XREAD STREAMS a",
        ],
    );
    check_errors(
        WRONG_COUNT,
        &[
            "ZUNIONSTORE a 0 b",
            "ZUNIONSTORE a 3 b",
            "MSETEX 3 a 1",
            "MIGRATE h 1 a 0 100 KEYS b",
        ],
    );
    check(&[("COMMAND GETKEYSANDFLAGS", NO_COMMAND)]);
}

#[test]
fn a_binary_key() {
    on_connection(|connection| {
        let words: [&[u8]; 4] = [b"COMMAND", b"GETKEYSANDFLAGS", b"GET", b"\0\r\n\xff"];
        let reply = b"*1\r\n*2\r\n$4\r\n\0\r\n\xff\r\n*2\r\n+RO\r\n+access\r\n";
        exchange(connection, &request(&words), reply);
    });
}

#[test]
fn flags_in_resp3_are_a_set() {
    on_connection(|connection| {
        connection.send(&request(&[b"HELLO", b"3"]));
        connection.send(&request(&[b"ECHO", b"after hello"]));
        let mut received = Vec::new();
        while !received.ends_with(b"after hello\r\n") {
            received.extend(connection.receive_exactly(1));
        }
        let keys = "a=RO+access b=OW+update";
        ask(connection, "SORT a STORE b", &keys_with_flags(keys, '~'));
    });
}

#[test]
fn flags_inside_a_transaction() {
    let keys = keys_with_flags("a=RO+access", '*');
    check(&[
        ("MULTI", OK),
        ("COMMAND GETKEYSANDFLAGS GET a", QUEUED),
        ("COMMAND GETKEYSANDFLAGS PING", QUEUED),
        ("EXEC", &[b"*2\r\n", &*keys, NO_KEYS].concat()),
    ]);
}

#[test]
fn entry_of_getkeysandflags() {
    on_connection(|connection| {
        let entry = "*1\r\n*10\r\n$23\r\ncommand|getkeysandflags\r\n:-3\r\n\
            *2\r\n+loading\r\n+stale\r\n:0\r\n:0\r\n:0\r\n*2\r\n+@slow\r\n+@connection\r\n\
            *0\r\n*0\r\n*0\r\n";
        let line = "COMMAND INFO command|getkeysandflags";
        run(connection, line, entry.as_bytes());
    });
}
