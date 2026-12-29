use support::{Connection, OK, bulk, check, exchange, on_connection, request, run};

const DISABLED: &[u8] = b"-ERR This instance has cluster support disabled\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn check_slot(connection: &mut Connection, key: &[u8], slot: u16) {
    println!("the key is \"{}\"", key.escape_ascii());
    let reply = format!(":{slot}\r\n");
    let line = request(&[b"CLUSTER", b"KEYSLOT", key]);
    exchange(connection, &line, reply.as_bytes());
}

fn check_slots(slots: &[(&[u8], u16)]) {
    on_connection(|connection| {
        for (key, slot) in slots {
            check_slot(connection, key, *slot);
        }
    });
}

fn receive_until(connection: &mut Connection, line: &str, end: &[u8]) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let end = bulk(end);
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn check_refused(line: &str, error: &str) {
    check(&[
        (line, error.as_bytes()),
        ("MULTI", OK),
        (line, error.as_bytes()),
        ("EXEC", ABORTED),
    ]);
}

#[test]
fn slots_of_known_keys() {
    check_slots(&[
        (b"123456789", 12739),
        (b"foo", 12182),
        (b"bar", 5061),
        (b"hello", 866),
        (b"a", 15495),
        (b"b", 3300),
    ]);
    check(&[("cluster keyslot foo", b":12182\r\n")]);
}

#[test]
fn slots_of_empty_and_binary_keys() {
    let all_bytes: Vec<u8> = (0..=255).collect();
    check_slots(&[
        (b"", 0),
        (b"\0", 0),
        (b"\0\xff", 7920),
        (b"\0\xff\r\n", 6261),
        (b"{\0\xff}b", 7920),
        (&all_bytes, 16155),
    ]);
}

#[test]
fn slots_of_keys_with_a_tag() {
    check_slots(&[
        (b"{a}b", 15495),
        (b"a{b}c", 3300),
        (b"{a}{b}", 15495),
        (b"}a{b}", 3300),
        (b"{{a}}b", 10276),
        (b"{user1000}.following", 3443),
    ]);
}

#[test]
fn slots_of_keys_with_braces_but_no_tag() {
    check_slots(&[
        (b"{}a", 10875),
        (b"{a", 10276),
        (b"a}", 5921),
        (b"a{}{b}", 15033),
        (b"{", 4092),
        (b"{}", 15257),
    ]);
}

#[test]
fn slots_of_long_keys() {
    let long = "x".repeat(10_000);
    check_slots(&[
        (long.as_bytes(), 10005),
        (format!("{{{long}}}z").as_bytes(), 10005),
        (format!("{long}{{a}}").as_bytes(), 15495),
    ]);
}

#[test]
fn keys_with_one_tag_have_the_slot_of_the_tag() {
    on_connection(|connection| {
        for (tag, slot) in [("123456789", 12739), ("foo", 12182), ("hello", 866)] {
            for key in [
                tag.to_string(),
                format!("{{{tag}}}"),
                format!("{{{tag}}}:name"),
                format!("user:{{{tag}}}"),
                format!("user:{{{tag}}}:{{other}}"),
            ] {
                check_slot(connection, key.as_bytes(), slot);
            }
        }
    });
}

#[test]
fn a_wrong_number_of_words() {
    for (line, name) in [
        ("CLUSTER", "cluster"),
        ("CLUSTER KEYSLOT", "cluster|keyslot"),
        ("cluster keyslot a b", "cluster|keyslot"),
        ("CLUSTER INFO text", "cluster|info"),
        ("CLUSTER COUNTKEYSINSLOT", "cluster|countkeysinslot"),
        ("CLUSTER GETKEYSINSLOT 1", "cluster|getkeysinslot"),
        ("CLUSTER MEET", "cluster|meet"),
        ("ASKING text", "asking"),
        ("READONLY text", "readonly"),
        ("READWRITE text", "readwrite"),
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check_refused(line, &error);
    }
}

#[test]
fn an_unknown_subcommand() {
    for (line, name) in [
        ("CLUSTER NOPE", "NOPE"),
        ("cluster nope a b", "nope"),
        ("CLUSTER ", ""),
    ] {
        let error = format!("-ERR unknown subcommand '{name}'. Try CLUSTER HELP.\r\n");
        check_refused(line, &error);
    }
}

#[test]
fn cluster_support_is_disabled() {
    on_connection(|connection| {
        for line in [
            "ASKING",
            "asking",
            "CLUSTER ADDSLOTS 1",
            "CLUSTER ADDSLOTSRANGE 1 2",
            "CLUSTER BUMPEPOCH",
            "CLUSTER COUNT-FAILURE-REPORTS node",
            "CLUSTER COUNTKEYSINSLOT 1",
            "CLUSTER DELSLOTS 1",
            "CLUSTER DELSLOTSRANGE 1 2",
            "CLUSTER FAILOVER",
            "CLUSTER FLUSHSLOTS",
            "CLUSTER FORGET node",
            "CLUSTER GETKEYSINSLOT 1 1",
            "CLUSTER GETSLOTMIGRATIONS",
            "CLUSTER HELP",
            "CLUSTER INFO",
            "cluster info",
            "CLUSTER LINKS",
            "CLUSTER MEET 127.0.0.1 1",
            "CLUSTER MYID",
            "CLUSTER MYSHARDID",
            "CLUSTER NODES",
            "CLUSTER REPLICAS node",
            "CLUSTER REPLICATE node",
            "CLUSTER RESET",
            "CLUSTER RESET HARD",
            "CLUSTER SAVECONFIG",
            "CLUSTER SET-CONFIG-EPOCH 1",
            "CLUSTER SETSLOT 1 STABLE",
            "CLUSTER SHARDS",
            "CLUSTER SLAVES node",
            "CLUSTER SLOT-STATS SLOTSRANGE 0 1",
            "CLUSTER SLOTS",
        ] {
            println!("{line}");
            run(connection, line, DISABLED);
        }
    });
}

#[test]
fn readonly_and_readwrite() {
    check(&[
        ("READONLY", OK),
        ("SET slots-readonly value", OK),
        ("GET slots-readonly", b"$5\r\nvalue\r\n"),
        ("READWRITE", OK),
        ("readwrite", OK),
        ("readonly", OK),
    ]);
}

#[test]
fn cluster_inside_a_transaction() {
    let replies = [
        b"*6\r\n:12182\r\n".as_slice(),
        &DISABLED.repeat(3),
        &OK.repeat(2),
    ]
    .concat();
    check(&[
        ("MULTI", OK),
        ("CLUSTER KEYSLOT foo", QUEUED),
        ("CLUSTER INFO", QUEUED),
        ("CLUSTER HELP", QUEUED),
        ("ASKING", QUEUED),
        ("READONLY", QUEUED),
        ("READWRITE", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn info_shows_that_cluster_mode_is_off() {
    on_connection(|connection| {
        let section = b"$30\r\n# Cluster\r\ncluster_enabled:0\r\n\r\n";
        run(connection, "INFO cluster", section);
        run(connection, "info CLUSTER", section);
        for line in ["INFO", "INFO all", "INFO server cluster"] {
            let reply = receive_until(connection, line, b"slots-info-end");
            assert!(reply.contains("\r\n# Cluster\r\ncluster_enabled:0\r\n"));
            assert!(reply.contains("\r\nserver_mode:standalone\r\n"));
        }
    });
}

#[test]
fn hello_shows_the_mode_standalone() {
    on_connection(|connection| {
        for line in ["HELLO", "HELLO 2", "HELLO 3"] {
            let reply = receive_until(connection, line, b"slots-hello-end");
            let mode = "\r\n$4\r\nmode\r\n$10\r\nstandalone\r\n";
            assert!(reply.contains(mode), "{line} was answered {reply:?}");
        }
        run(connection, "CLUSTER KEYSLOT foo", b":12182\r\n");
        run(connection, "CLUSTER INFO", DISABLED);
    });
}
