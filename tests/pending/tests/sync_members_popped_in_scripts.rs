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

fn read_until_end(replica: &mut Connection, client: &mut Connection) -> Vec<String> {
    run(client, "SET stream:end 1", OK);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(replica));
    }
    changes.pop();
    assert_eq!(changes.remove(0), "SELECT 0");
    changes
}

#[test]
fn a_member_popped_in_a_script_is_sent_as_srem() {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    let lines = [
        ("SADD pop:set a", ":1\r\n"),
        (
            "EVAL return(redis.call('SPOP',KEYS[1])) 1 pop:set",
            "$1\r\na\r\n",
        ),
        (
            "EVAL return(redis.call('SPOP',KEYS[1])) 1 pop:set",
            "$-1\r\n",
        ),
        ("SADD pop:set b", ":1\r\n"),
        (
            "EVAL return{redis.call('SPOP',KEYS[1]),redis.call('SET',KEYS[2],1)} 2 pop:set pop:text",
            "*2\r\n$1\r\nb\r\n+OK\r\n",
        ),
    ];
    for (line, reply) in lines {
        run(&mut client, line, reply.as_bytes());
    }
    let expected = [
        "SADD pop:set a",
        "SREM pop:set a",
        "SADD pop:set b",
        "MULTI",
        "SREM pop:set b",
        "SET pop:text 1",
        "EXEC",
    ];
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}

#[test]
fn the_last_member_is_sent_as_srem_only_without_a_count() {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    for (line, reply) in [
        ("SADD pop:set a", ":1\r\n"),
        ("SPOP pop:set", "$1\r\na\r\n"),
        ("SADD pop:set a", ":1\r\n"),
        ("SPOP pop:set 1", "*1\r\n$1\r\na\r\n"),
    ] {
        run(&mut client, line, reply.as_bytes());
    }
    let expected = [
        "SADD pop:set a",
        "SREM pop:set a",
        "SADD pop:set a",
        "UNLINK pop:set",
    ];
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}
