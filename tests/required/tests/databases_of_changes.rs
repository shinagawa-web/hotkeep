use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

fn wait_for(connection: &mut Connection, line: &str, wanted: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        connection.send(&request(&words));
        let (reply, _) = connection.receive_for(Duration::from_millis(10));
        if reply == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: {}",
            reply.escape_ascii()
        );
    }
}

fn select(server: &OwnServer, database: usize) -> Connection {
    let mut connection = server.connect(&format!("database {database}: "));
    run(&mut connection, &format!("SELECT {database}"), OK);
    connection
}

fn follow(server: &OwnServer, primary: &OwnServer) {
    let mut connection = server.connect("follower: ");
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut connection, &line, OK);
}

fn expect_last(server: &OwnServer, database: usize, field: &str) {
    let mut connection = select(server, database);
    let wanted = bulk(database.to_string().as_bytes());
    wait_for(&mut connection, &format!("HGET hash {field}"), &wanted);
}

#[test]
fn changes_reach_their_databases_on_every_replica() {
    let [first, second, third, late] = [(); 4].map(|()| start_server());
    let mut databases = [0, 1, 12].map(|database| select(&first, database));
    follow(&second, &first);
    follow(&third, &second);
    for (connection, database) in databases.iter_mut().zip([0, 1, 12]) {
        run(
            connection,
            &format!("HSET hash start {database}"),
            b":1\r\n",
        );
    }
    for database in [0, 1, 12] {
        expect_last(&third, database, "start");
    }
    for field in ["a", "b", "c"] {
        for (connection, database) in databases.iter_mut().zip([0, 1, 12]) {
            run(
                connection,
                &format!("HSET hash {field} {database}"),
                b":1\r\n",
            );
            run(
                connection,
                &format!("hset hash {field}{field} 1"),
                b":1\r\n",
            );
        }
    }
    follow(&late, &first);
    expect_last(&late, 12, "start");
    run(&mut databases[2], "HSET hash last 12", b":1\r\n");
    run(&mut databases[2], "PUBLISH channel text", b":0\r\n");
    run(&mut databases[2], "HINCRBY hash last 0", b":12\r\n");
    run(&mut databases[0], "HSET hash last 0", b":1\r\n");
    run(&mut databases[1], "HSET hash last 1", b":1\r\n");
    for server in [&second, &third, &late] {
        for database in [0, 1, 12] {
            expect_last(server, database, "last");
            let mut connection = select(server, database);
            run(&mut connection, "HLEN hash", b":8\r\n");
        }
    }
}

#[test]
fn changes_after_a_transaction_in_two_databases_reach_theirs() {
    let [first, second] = [(); 2].map(|()| start_server());
    let mut databases = [0, 1, 2].map(|database| select(&first, database));
    follow(&second, &first);
    for (connection, database) in databases.iter_mut().zip([0, 1, 2]) {
        run(
            connection,
            &format!("HSET hash start {database}"),
            b":1\r\n",
        );
        expect_last(&second, database, "start");
    }
    run(&mut databases[0], "MULTI", OK);
    for line in [
        "HSET hash a 0",
        "HSET hash b 0",
        "SELECT 1",
        "HSET hash a 1",
        "SELECT 2",
        "HSET hash a 2",
        "HSET hash b 2",
        "SELECT 0",
    ] {
        run(&mut databases[0], line, b"+QUEUED\r\n");
    }
    let replies = b"*8\r\n:1\r\n:1\r\n+OK\r\n:1\r\n+OK\r\n:1\r\n:1\r\n+OK\r\n";
    run(&mut databases[0], "EXEC", replies);
    for (connection, database) in databases.iter_mut().zip([0, 1, 2]).rev() {
        run(connection, &format!("HSET hash last {database}"), b":1\r\n");
    }
    for (database, length) in [(0, 4), (1, 3), (2, 4)] {
        expect_last(&second, database, "last");
        expect_last(&second, database, "a");
        let mut connection = select(&second, database);
        run(
            &mut connection,
            "HLEN hash",
            format!(":{length}\r\n").as_bytes(),
        );
    }
}
