use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, run, start_server};

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn follow(server: &OwnServer) -> Connection {
    let mut connection = server.connect("replica: ");
    connection.send(b"SYNC\r\n");
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut connection);
    }
    connection.receive_exactly(line[1..].parse().unwrap());
    wait_until_followed(server);
    connection
}

// Right after the copy the server can still see it as not done.
fn wait_until_followed(server: &OwnServer) {
    let mut client = server.connect("info: ");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        client.send(b"INFO replication\r\n");
        let length: usize = read_line(&mut client)[1..].parse().unwrap();
        let info = client.receive_exactly(length + 2).to_vec();
        if String::from_utf8(info).unwrap().contains("state=online") {
            return;
        }
        assert!(Instant::now() < deadline, "the replica is not online");
        sleep(Duration::from_millis(5));
    }
}

fn read_change(connection: &mut Connection) -> String {
    loop {
        let count = read_line(connection)[1..].parse().unwrap();
        let mut words = Vec::new();
        for _ in 0..count {
            read_line(connection);
            words.push(read_line(connection));
        }
        words[0].make_ascii_uppercase();
        if words[0] != "PING" {
            return words.join(" ");
        }
    }
}

// Runs the lines and compares the whole stream with the expected changes, without
// those of a read by a group, which hold the time of the read.
fn compare(lines: &[&str], expected: &[&str]) {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    for line in lines.iter().chain(&["SET stream:end 1"]) {
        client.send(format!("{line}\r\n").as_bytes());
    }
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(&mut replica));
        changes.pop_if(|change| change.starts_with("XCLAIM "));
    }
    changes.pop();
    assert_eq!(changes.remove(0), "SELECT 0");
    assert_eq!(changes, expected);
}

#[test]
fn a_flush_keeps_its_mode() {
    let lines = [
        "FLUSHALL",
        "FLUSHDB",
        "FLUSHALL ASYNC",
        "FLUSHALL SYNC",
        "FLUSHDB ASYNC",
        "FLUSHDB SYNC",
    ];
    let expected = [
        "FLUSHALL",
        "FLUSHDB",
        "FLUSHALL ASYNC",
        "FLUSHALL SYNC",
        "FLUSHDB ASYNC",
        "FLUSHDB SYNC",
    ];
    compare(&lines, &expected);
}

#[test]
fn xdelex_is_sent_as_xdel_and_xack() {
    let lines = [
        "XADD s 1-1 a 1",
        "XADD s 2-1 a 1",
        "XADD s 3-1 a 1",
        "XADD s 4-1 a 1",
        "XADD s 5-1 a 1",
        "XADD s 6-1 a 1",
        "XADD s 7-1 a 1",
        "XGROUP CREATE s g 0",
        "XGROUP CREATE s f 0",
        "XGROUP CREATE s b 0",
        "XREADGROUP GROUP g c STREAMS s >",
        "XREADGROUP GROUP f c COUNT 3 STREAMS s >",
        "XDELEX s IDS 3 2-1 1-1 2-1",
        "XDELEX s DELREF IDS 3 4 4-1 3-1",
        "XDELEX s DELREF IDS 1 1-1",
        "XDELEX s ACKED IDS 1 5-1",
        "XDELEX s KEEPREF IDS 1 6-1",
        "XDELEX s IDS 1 9-9",
    ];
    let expected = [
        "XADD s 1-1 a 1",
        "XADD s 2-1 a 1",
        "XADD s 3-1 a 1",
        "XADD s 4-1 a 1",
        "XADD s 5-1 a 1",
        "XADD s 6-1 a 1",
        "XADD s 7-1 a 1",
        "XGROUP CREATE s g 0",
        "XGROUP CREATE s f 0",
        "XGROUP CREATE s b 0",
        "MULTI",
        "XGROUP SETID s g 7-1 ENTRIESREAD 7",
        "EXEC",
        "MULTI",
        "XGROUP SETID s f 3-1 ENTRIESREAD 3",
        "EXEC",
        "XDEL s 2-1 1-1",
        "MULTI",
        "XACK s f 3-1",
        "XACK s g 4-1 3-1",
        "XDEL s 4-1 3-1",
        "EXEC",
        "MULTI",
        "XACK s f 1-1",
        "XACK s g 1-1",
        "EXEC",
        "XDEL s 6-1",
    ];
    compare(&lines, &expected);
}

#[test]
fn xackdel_is_sent_as_xack_and_xdel() {
    let lines = [
        "XADD s 1-1 a 1",
        "XADD s 2-1 a 1",
        "XADD s 3-1 a 1",
        "XADD s 4-1 a 1",
        "XADD s 5-1 a 1",
        "XADD s 6-1 a 1",
        "XADD s 7-1 a 1",
        "XGROUP CREATE s g 0",
        "XGROUP CREATE s f 0",
        "XGROUP CREATE s b 0",
        "XREADGROUP GROUP g c STREAMS s >",
        "XREADGROUP GROUP f c STREAMS s >",
        "XACKDEL s g ACKED IDS 2 5-1 6-1",
        "XACKDEL s f ACKED IDS 2 5-1 9-9",
        "XACKDEL s g KEEPREF IDS 2 7-1 4-1",
        "XACKDEL s f DELREF IDS 1 7-1",
        "XACKDEL s g DELREF IDS 2 3-1 1-1",
        "XACKDEL s g IDS 1 1-1",
        "XACKDEL s g IDS 1 2-1",
    ];
    let expected = [
        "XADD s 1-1 a 1",
        "XADD s 2-1 a 1",
        "XADD s 3-1 a 1",
        "XADD s 4-1 a 1",
        "XADD s 5-1 a 1",
        "XADD s 6-1 a 1",
        "XADD s 7-1 a 1",
        "XGROUP CREATE s g 0",
        "XGROUP CREATE s f 0",
        "XGROUP CREATE s b 0",
        "MULTI",
        "XGROUP SETID s g 7-1 ENTRIESREAD 7",
        "EXEC",
        "MULTI",
        "XGROUP SETID s f 7-1 ENTRIESREAD 7",
        "EXEC",
        "XACK s g 5-1 6-1",
        "XACK s f 5-1",
        "MULTI",
        "XACK s g 7-1 4-1",
        "XDEL s 7-1 4-1",
        "EXEC",
        "XACK s f 7-1",
        "MULTI",
        "XACK s f 3-1 1-1",
        "XACK s g 3-1 1-1",
        "XDEL s 3-1 1-1",
        "EXEC",
        "MULTI",
        "XACK s g 2-1",
        "XDEL s 2-1",
        "EXEC",
    ];
    compare(&lines, &expected);
}

#[test]
fn delex_is_sent_as_del() {
    let lines = [
        "SET a 1",
        "DELEX a IFEQ 2",
        "DELEX a IFEQ 1",
        "SET a 1",
        "DELEX a IFNE 2",
    ];
    let expected = ["SET a 1", "DEL a", "SET a 1", "DEL a"];
    compare(&lines, &expected);
}

#[test]
fn counters_keep_the_time() {
    let lines = [
        "SET a 1",
        "INCRBYFLOAT a 1.5",
        "INCREX a BYFLOAT 2.5",
        "INCREX c",
        "INCREX c BYINT 2 UBOUND 5",
        "INCREX c BYINT 9 UBOUND 5",
        "INCREX c BYINT 2 PXAT 4102444800000",
        "INCREX c",
        "INCRBYFLOAT c 0.5",
        "INCREX d PERSIST",
        "SET d x",
        "INCRBYFLOAT d 1",
        "MULTI",
        "INCRBYFLOAT a 1",
        "INCREX e",
        "EXEC",
    ];
    let expected = [
        "SET a 1",
        "SET a 2.5 KEEPTTL",
        "SET a 5 KEEPTTL",
        "SET c 1 KEEPTTL",
        "SET c 3 KEEPTTL",
        "SET c 5 PXAT 4102444800000",
        "SET c 6 KEEPTTL",
        "SET c 6.5 KEEPTTL",
        "SET d 1",
        "SET d x",
        "MULTI",
        "SET a 6 KEEPTTL",
        "SET e 1 KEEPTTL",
        "EXEC",
    ];
    compare(&lines, &expected);
}

#[test]
fn fields_of_hashes_keep_their_times() {
    let lines = [
        "HSET h a 1 b 2",
        "HSETEX h KEEPTTL FIELDS 1 a 2",
        "HSETEX h FIELDS 1 a 3",
        "HSETEX h PXAT 4102444800000 FIELDS 1 a 2",
        "HSETEX h KEEPTTL FIELDS 2 a 4 b 1",
        "HINCRBY h a 3",
        "HINCRBY h b 3",
        "HINCRBYFLOAT h a 1.5",
    ];
    let expected = [
        "HSET h a 1 b 2",
        "HSETEX h KEEPTTL FIELDS 1 a 2",
        "HSETEX h FIELDS 1 a 3",
        "HSETEX h PXAT 4102444800000 FIELDS 1 a 2",
        "HSETEX h KEEPTTL FIELDS 2 a 4 b 1",
        "HSETEX h PXAT 4102444800000 FIELDS 1 a 7",
        "HSET h b 4",
        "HSETEX h PXAT 4102444800000 FIELDS 1 a 8.5",
    ];
    compare(&lines, &expected);
}

#[test]
fn the_last_fields_removed_by_a_past_time_are_sent_as_hdel() {
    let lines = [
        "HSET h a 1 b 1",
        "HPEXPIREAT h 1 FIELDS 3 b a x",
        "HSET h a 1 b 1",
        "HEXPIREAT h 1 FIELDS 2 a b",
        "HSET h a 1 b 1",
        "HPEXPIRE h 0 FIELDS 2 a b",
        "HSET h a 1 b 1",
        "HEXPIRE h 0 FIELDS 2 a b",
        "HSET h a 1 b 1",
        "HGETEX h PXAT 1 FIELDS 3 x b a",
        "HSET h a 1 b 1",
        "HSETEX h PXAT 1 FIELDS 4 b 1 a 1 b 1 x 1",
    ];
    let expected = [
        "HSET h a 1 b 1",
        "HDEL h b a",
        "HSET h a 1 b 1",
        "HDEL h a b",
        "HSET h a 1 b 1",
        "HDEL h a b",
        "HSET h a 1 b 1",
        "HDEL h a b",
        "HSET h a 1 b 1",
        "HDEL h b a",
        "HSET h a 1 b 1",
        "HDEL h b a",
    ];
    compare(&lines, &expected);
}

#[test]
fn trims_are_sent_as_they_came() {
    let lines = [
        "XADD x MAXLEN ~ 9 1-1 a 1",
        "XADD x NOMKSTREAM 1-2 a 1",
        "XADD x NOMKSTREAM MAXLEN 2 1-3 a 1",
        "XADD x MAXLEN = 2 1-4 a 1",
        "XADD x MAXLEN ~ 2 1-5 a 1",
        "XADD x MINID 1-4 1-6 a 1",
        "XADD x NOMKSTREAM MINID ~ 1-4 LIMIT 10 1-7 a 1",
        "XADD x maxlen 1 nomkstream 1-* a 1",
        "XADD x LIMIT 5 MAXLEN ~ 2 1-9 a 1",
        "XTRIM x MAXLEN 1",
        "XTRIM x MAXLEN 1",
        "XADD x 2-1 a 1",
        "XTRIM x MINID = 2",
        "XTRIM x MINID ~ 9",
        "XADD x MINID ~ 9 2-2 a 1",
        "XTRIM x MAXLEN ~ 0",
    ];
    let expected = [
        "XADD x MAXLEN = 1 1-1 a 1",
        "XADD x NOMKSTREAM 1-2 a 1",
        "XADD x NOMKSTREAM MAXLEN 2 1-3 a 1",
        "XADD x MAXLEN = 2 1-4 a 1",
        "XADD x MAXLEN = 3 1-5 a 1",
        "XADD x MINID 1-4 1-6 a 1",
        "XADD x NOMKSTREAM MINID = 1-1 1-7 a 1",
        "XADD x maxlen 1 nomkstream 1-8 a 1",
        "XADD x MAXLEN = 2 1-9 a 1",
        "XTRIM x MAXLEN 1",
        "XADD x 2-1 a 1",
        "XTRIM x MINID = 2",
        "XTRIM x MINID = 18446744073709551615-18446744073709551615",
        "XADD x MINID = 18446744073709551615-18446744073709551615 2-2 a 1",
    ];
    compare(&lines, &expected);
}

#[test]
fn sort_of_a_set_is_sent_as_it_came() {
    let lines = [
        "SADD t pear fig apple",
        "ZADD z 3 a 1 b 2 c",
        "SADD u 3 1 1.0",
        "SORT t BY nosort STORE d",
        "SORT t ALPHA DESC LIMIT 0 2 STORE d",
        "SORT z BY nosort DESC STORE d",
        "SORT u STORE d",
        "SORT none STORE d",
    ];
    let expected = [
        "SADD t pear fig apple",
        "ZADD z 3 a 1 b 2 c",
        "SADD u 3 1 1.0",
        "SORT t BY nosort STORE d",
        "SORT t ALPHA DESC LIMIT 0 2 STORE d",
        "SORT z BY nosort DESC STORE d",
        "SORT u STORE d",
        "SORT none STORE d",
    ];
    compare(&lines, &expected);
}

// The copy is larger than what the sockets hold, so it cannot end before it is read.
// Its texts are mixed letters, which cannot be packed.
#[test]
fn a_flush_with_a_mode_during_the_copy_is_sent() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let mut state = 1_u64;
    for number in 0..80 {
        let letters = (0..200_000).map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            char::from(b'0' + (state >> 58) as u8)
        });
        let value: String = letters.collect();
        run(&mut client, &format!("SET large:{number} {value}"), OK);
    }
    let mut replica = server.connect("replica: ");
    run(&mut replica, "REPLCONF capa eof", OK);
    replica.send(b"PSYNC ? -1\r\n");
    let mut line = read_line(&mut replica);
    while !line.starts_with("$EOF:") {
        line = read_line(&mut replica);
    }
    run(&mut client, "FLUSHDB ASYNC", OK);
    run(&mut client, "SET after:flush 1", OK);
    let mark = &line.as_bytes()["$EOF:".len()..];
    let mut copy = replica.receive_exactly(mark.len()).to_vec();
    while !copy.ends_with(mark) {
        copy.extend(replica.receive_exactly(1));
    }
    replica.send(b"REPLCONF ACK 0\r\n");
    let mut changes = vec![read_change(&mut replica)];
    while changes
        .last()
        .is_some_and(|last| last != "SET after:flush 1")
    {
        changes.push(read_change(&mut replica));
    }
    changes.retain(|change| change != "SELECT 0");
    assert_eq!(changes, ["FLUSHDB ASYNC", "SET after:flush 1"]);
}
