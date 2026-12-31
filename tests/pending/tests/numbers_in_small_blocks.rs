use support::{
    Connection, OwnServer, array, on_connection, request, run, start_server, start_server_with,
};

fn fill(connection: &mut Connection, key: &str, first: i64, count: i64) {
    for number in 0..count {
        let line = format!("SADD {key} {}", first + number);
        run(connection, &line, b":1\r\n");
    }
}

fn sorted(first: i64, count: i64) -> Vec<u8> {
    let numbers = first..first + count;
    array(&numbers.map(|number| number.to_string()).collect::<Vec<_>>())
}

fn expect_whole(connection: &mut Connection, key: &str) {
    run(
        connection,
        &format!("OBJECT ENCODING {key}"),
        b"$6\r\nintset\r\n",
    );
}

#[test]
fn numbers_of_each_width_grow_and_shrink() {
    on_connection(|connection| {
        for (key, first) in [("two", 1000), ("four", 100_000), ("eight", 5_000_000_000)] {
            fill(connection, key, first, 40);
            run(connection, &format!("SMEMBERS {key}"), &sorted(first, 40));
            for number in (2..40).rev() {
                let line = format!("SREM {key} {}", first + number);
                run(connection, &line, b":1\r\n");
                run(
                    connection,
                    &format!("SMEMBERS {key}"),
                    &sorted(first, number),
                );
            }
            fill(connection, key, first + 2, 38);
            run(connection, &format!("SMEMBERS {key}"), &sorted(first, 40));
            expect_whole(connection, key);
        }
    });
}

#[test]
fn a_wider_number_moves_the_others() {
    on_connection(|connection| {
        run(connection, "SADD wider 1000 1001 1002", b":3\r\n");
        run(connection, "SADD wider 100000", b":1\r\n");
        run(connection, "SADD wider -5000000000", b":1\r\n");
        let numbers = ["-5000000000", "1000", "1001", "1002", "100000"];
        run(connection, "SMEMBERS wider", &array(&numbers));
        expect_whole(connection, "wider");
    });
}

#[test]
fn a_text_changes_the_form_and_numbers_stay() {
    on_connection(|connection| {
        for count in [1, 14, 15, 100] {
            let key = format!("text{count}");
            fill(connection, &key, 1000, count);
            run(connection, &format!("SADD {key} word"), b":1\r\n");
            run(
                connection,
                &format!("OBJECT ENCODING {key}"),
                b"$8\r\nlistpack\r\n",
            );
            for number in 0..count {
                let line = format!("SISMEMBER {key} {}", 1000 + number);
                run(connection, &line, b":1\r\n");
            }
            run(
                connection,
                &format!("SCARD {key}"),
                format!(":{}\r\n", count + 1).as_bytes(),
            );
        }
    });
}

#[test]
fn numbers_past_the_limit_change_the_form() {
    on_connection(|connection| {
        fill(connection, "limit", 1000, 512);
        expect_whole(connection, "limit");
        run(connection, "SADD limit 9000", b":1\r\n");
        run(connection, "OBJECT ENCODING limit", b"$9\r\nhashtable\r\n");
        run(connection, "SCARD limit", b":513\r\n");
    });
}

#[test]
fn copies_do_not_share_their_numbers() {
    on_connection(|connection| {
        fill(connection, "from", 1000, 14);
        run(connection, "COPY from to", b":1\r\n");
        fill(connection, "to", 1014, 1);
        run(connection, "SMEMBERS from", &sorted(1000, 14));
        run(connection, "SMEMBERS to", &sorted(1000, 15));
    });
}

fn is_there(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"EXISTS", b"last"]));
    connection.receive_exactly(4) == b":1\r\n"
}

fn start_replica(primary: &OwnServer) -> OwnServer {
    let port = primary.port().to_string();
    start_server_with(&["--replicaof", "127.0.0.1", &port], &[])
}

#[test]
fn a_replica_holds_the_same_numbers() {
    let primary = start_server();
    let mut writer = primary.connect("writer");
    for (key, count) in [("few", 14), ("more", 15)] {
        fill(&mut writer, key, 1000, count);
    }
    run(&mut writer, "SADD last 1", b":1\r\n");
    let replica = start_replica(&primary);
    let mut reader = replica.connect("reader");
    while !is_there(&mut reader) {}
    run(&mut reader, "SMEMBERS few", &sorted(1000, 14));
    run(&mut reader, "SMEMBERS more", &sorted(1000, 15));
    expect_whole(&mut reader, "few");
}

#[test]
fn a_saved_file_holds_the_same_numbers() {
    let server = start_server();
    let mut connection = server.connect("before: ");
    fill(&mut connection, "few", 1000, 14);
    fill(&mut connection, "more", 1000, 15);
    run(&mut connection, "SAVE", b"+OK\r\n");
    server.start_again();
    let mut connection = server.connect("after: ");
    run(&mut connection, "SMEMBERS few", &sorted(1000, 14));
    run(&mut connection, "SMEMBERS more", &sorted(1000, 15));
    expect_whole(&mut connection, "more");
}

#[test]
fn small_hashes_with_times_change_and_shrink() {
    on_connection(|connection| {
        run(connection, "HSET timed a 1 b 2 c 3", b":3\r\n");
        run(connection, "HEXPIRE timed 1000 FIELDS 1 b", b"*1\r\n:1\r\n");
        run(connection, "HSET timed d 4", b":1\r\n");
        run(connection, "HSET timed a 5", b":0\r\n");
        run(connection, "OBJECT ENCODING timed", b"$8\r\nlistpack\r\n");
        run(connection, "HDEL timed c", b":1\r\n");
        run(connection, "HGET timed a", b"$1\r\n5\r\n");
        run(connection, "HPERSIST timed FIELDS 1 b", b"*1\r\n:1\r\n");
        run(
            connection,
            "HMGET timed a b c d",
            b"*4\r\n$1\r\n5\r\n$1\r\n2\r\n$-1\r\n$1\r\n4\r\n",
        );
    });
}
