use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const START: [&str; 14] = [
    "RPUSH list a b c d e f g h i j k l m n o p q r s t u v w x y z",
    "RPUSH other 1 2 3",
    "SADD set a b c d e f g h i j k l m n o p q r s t u v w x y z",
    "SADD members 1 2 3",
    "HSET hash a 1 b 2 c 3 d 4 e 5 f 6 g 7",
    "HSET ending a 1 b 2 c 3",
    "ZADD zset 1 a 2 b 3 c 4 d 5 e 6 f 7 g 8 h 9 i 10 j 11 k 12 l 13 m 14 n",
    "SET text some-text",
    "XADD stream 1-1 a 1",
    "XADD stream 2-1 a 2",
    "XADD stream 3-1 a 3",
    "XADD stream 4-1 a 4",
    "XGROUP CREATE stream group 0",
    "XREADGROUP GROUP group reader COUNT 3 STREAMS stream >",
];
const QUESTIONS: [&str; 24] = [
    "LRANGE list 0 -1",
    "LRANGE other 0 -1",
    "SORT_RO set ALPHA",
    "SORT_RO members ALPHA",
    "HLEN hash",
    "HMGET hash a b c d e f g h",
    "HPEXPIRETIME hash FIELDS 7 a b c d e f g",
    "HLEN ending",
    "HMGET ending a b c d",
    "HPEXPIRETIME ending FIELDS 4 a b c d",
    "ZRANGE zset 0 -1 WITHSCORES",
    "GET text",
    "XRANGE stream - +",
    "XPENDING stream group",
    "XINFO GROUPS stream",
    "XLEN stream",
    "PEXPIRETIME list",
    "PEXPIRETIME set",
    "PEXPIRETIME hash",
    "PEXPIRETIME zset",
    "PEXPIRETIME text",
    "PEXPIRETIME stream",
    "DBSIZE",
    "EXISTS list other set members hash ending zset text stream",
];
const CHANGES: [&str; 59] = [
    "SPOP set",
    "SPOP set 3",
    "SMOVE set members a",
    "SMOVE members set 1",
    "SMOVE members new 2",
    "LTRIM list 1 -2",
    "LREM list 1 d",
    "LREM list 1 missing",
    "LSET list 2 changed",
    "LINSERT list BEFORE g added",
    "LINSERT list AFTER g added",
    "LMOVE list other LEFT RIGHT",
    "LMOVE list other RIGHT LEFT",
    "LMOVE list list LEFT RIGHT",
    "LMOVE list created LEFT RIGHT",
    "RPOPLPUSH list other",
    "RPOPLPUSH list list",
    "LMPOP 2 missing list RIGHT COUNT 2",
    "LMPOP 1 list LEFT",
    "BLPOP missing list 1",
    "BRPOP list 1",
    "BLMOVE list other LEFT LEFT 1",
    "BRPOPLPUSH list other 1",
    "BLMPOP 1 1 list LEFT",
    "HINCRBY hash a 5",
    "HINCRBY hash h 5",
    "HINCRBYFLOAT hash b 0.1",
    "HINCRBYFLOAT hash b 0.2",
    "HEXPIRE hash 1000 FIELDS 3 c d missing",
    "HPEXPIRE hash 2000000 NX FIELDS 2 c e",
    "HEXPIRE hash 3000 FIELDS 1 c",
    "HEXPIRE hash 0 FIELDS 1 f",
    "HINCRBY hash c 5",
    "ZINCRBY zset 0.1 c",
    "ZINCRBY zset 0.2 c",
    "ZINCRBY zset 1e300 d",
    "ZINCRBY zset inf e",
    "ZADD zset INCR 0.7 f",
    "ZPOPMIN zset",
    "ZPOPMAX zset 2",
    "ZREMRANGEBYRANK zset 0 0",
    "ZREMRANGEBYSCORE zset 13 14",
    "ZMPOP 2 missing zset MAX COUNT 2",
    "BZPOPMIN zset 1",
    "BZPOPMAX zset 1",
    "BZMPOP 1 1 zset MIN",
    "XACK stream group 1-1",
    "XDEL stream 2-1",
    "XTRIM stream MAXLEN 2",
    "XREADGROUP GROUP group reader COUNT 1 STREAMS stream >",
    "XADD stream 9-1 a 9",
    "XADD stream 9-2 a 10",
    "XADD stream NOMKSTREAM 9-3 a 11",
    "XADD stream MAXLEN 4 * a 12",
    "XADD stream MAXLEN ~ 1 LIMIT 5 * a 13",
    "XADD stream MINID 9-2 * a 14 b 15",
    "XREADGROUP GROUP group reader STREAMS stream 0",
    "XREADGROUP GROUP group second COUNT 1 NOACK STREAMS stream >",
    "XREADGROUP GROUP group third BLOCK 1000 STREAMS stream >",
];

fn send_line(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    let end = bulk(b"end of the reply");
    send_line(connection, line);
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn change(primary: &mut Connection, line: &str) {
    let reply = answer(primary, line);
    let text = String::from_utf8_lossy(&reply);
    assert!(!text.starts_with('-'), "{line}: {text}");
}

fn wait_for_replica(primary: &mut Connection, replica: &mut Connection, mark: &str) {
    run(primary, &format!("SET mark {mark}"), OK);
    let deadline = Instant::now() + Duration::from_secs(10);
    let arrived = answer(primary, "GET mark");
    while answer(replica, "GET mark") != arrived {
        assert!(Instant::now() < deadline, "{mark} did not arrive");
        sleep(Duration::from_millis(1));
    }
}

fn compare(primary: &mut Connection, replica: &mut Connection, after: &str) {
    wait_for_replica(primary, replica, &after.replace(' ', "_"));
    for question in QUESTIONS {
        let (left, right) = (answer(primary, question), answer(replica, question));
        let (left, right) = (
            String::from_utf8_lossy(&left),
            String::from_utf8_lossy(&right),
        );
        assert_eq!(left, right, "{question} after {after}");
    }
}

fn start_pair() -> (OwnServer, OwnServer, Connection, Connection) {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    wait_for_replica(&mut primary, &mut replica, "started");
    for line in START {
        change(&mut primary, line);
    }
    (first, second, primary, replica)
}

#[test]
fn each_change_of_a_part_arrives() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in CHANGES {
        change(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
}

#[test]
fn changes_of_parts_arrive_in_a_transaction() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    run(&mut primary, "MULTI", OK);
    for line in CHANGES {
        run(&mut primary, line, b"+QUEUED\r\n");
    }
    change(&mut primary, "EXEC");
    compare(&mut primary, &mut replica, "a transaction");
}

#[test]
fn changes_of_parts_of_expiring_keys_arrive() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for key in ["list", "set", "hash", "zset", "text", "stream"] {
        change(&mut primary, &format!("EXPIRE {key} 1000"));
    }
    for line in CHANGES {
        change(&mut primary, line);
    }
    compare(&mut primary, &mut replica, "all changes");
}

#[test]
fn changes_of_fields_that_expire_arrive() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in [
        "HPEXPIRE ending 60 FIELDS 1 a",
        "HEXPIRE ending 1000 FIELDS 1 b",
        "HINCRBY ending b 1",
        "HINCRBY ending c 1",
    ] {
        change(&mut primary, line);
    }
    sleep(Duration::from_millis(80));
    change(&mut primary, "HINCRBY ending a 1");
    for line in [
        "XREADGROUP GROUP group reader STREAMS list >",
        "HEXPIRE text 10 FIELDS 1 a",
    ] {
        assert!(answer(&mut primary, line).starts_with(b"-WRONGTYPE"));
    }
    compare(&mut primary, &mut replica, "an expired field");
}

#[test]
fn changes_of_texts_arrive() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in [
        "APPEND text -and-more",
        "SETRANGE text 3 changed",
        "SETRANGE text 40 later",
        "SETBIT text 9 1",
        "SETBIT text 400 1",
    ] {
        change(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
}

#[test]
fn items_taken_by_waiting_clients_leave_the_replica() {
    let (first, _second, mut primary, mut replica) = start_pair();
    let mut waiting = first.connect("waiting: ");
    for (line, added) in [
        ("BLPOP queue 0", "RPUSH queue a b c"),
        ("BRPOP missing queue 0", "RPUSH queue d e f"),
        ("BLMOVE queue other LEFT RIGHT 0", "RPUSH queue g h"),
        ("BZPOPMIN scores 0", "ZADD scores 1 a 2 b"),
    ] {
        change(&mut primary, "DEL queue scores");
        send_line(&mut waiting, line);
        sleep(Duration::from_millis(50));
        change(&mut primary, added);
        for question in ["LRANGE queue 0 -1", "ZRANGE scores 0 -1"] {
            wait_for_replica(&mut primary, &mut replica, "waited");
            assert_eq!(
                answer(&mut primary, question),
                answer(&mut replica, question)
            );
        }
        compare(&mut primary, &mut replica, line);
    }
}
