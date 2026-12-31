use support::{Connection, OK, OwnServer, run, start_server};

const RULES: [&str; 2] = ["volatile-lru", "volatile-ttl"];
const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const ONE: &[u8] = b":1\r\n";
const NONE: &[u8] = b":0\r\n";

fn start_with(rule: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    let line = format!("CONFIG SET maxmemory-policy {rule}");
    run(&mut connection, &line, OK);
    (server, connection)
}

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET maxmemory {limit}"), OK);
}

fn expect_nothing_to_remove(connection: &mut Connection) {
    set_limit(connection, "1");
    run(connection, "SET new v", OUT_OF_MEMORY);
    run(connection, "EXISTS new", NONE);
    run(connection, "GET plain", b"$1\r\nv\r\n");
    run(connection, "DBSIZE", ONE);
}

#[test]
fn expiries_taken_away_without_a_limit() {
    for rule in RULES {
        for line in ["DEL ending", "FLUSHDB SYNC", "SWAPDB 0 1"] {
            let (_server, mut connection) = start_with(rule);
            set_limit(&mut connection, "1gb");
            run(&mut connection, "SET ending v EX 5000", OK);
            set_limit(&mut connection, "0");
            let reply = [OK, ONE][usize::from(line.starts_with("DEL"))];
            run(&mut connection, line, reply);
            run(&mut connection, "SELECT 1", OK);
            run(&mut connection, "FLUSHDB SYNC", OK);
            run(&mut connection, "SELECT 0", OK);
            run(&mut connection, "SET plain v", OK);
            expect_nothing_to_remove(&mut connection);
        }
    }
}

#[test]
fn expiries_given_without_a_limit() {
    for rule in RULES {
        let (_server, mut connection) = start_with(rule);
        for _ in 0..3 {
            set_limit(&mut connection, "0");
            run(&mut connection, "SET plain v", OK);
            run(&mut connection, "SET ending v EX 5000", OK);
            run(&mut connection, "SET other v EX 5000", OK);
            run(&mut connection, "PERSIST other", ONE);
            run(&mut connection, "DEL other", ONE);
            set_limit(&mut connection, "1");
            run(&mut connection, "EXISTS plain", ONE);
            run(&mut connection, "EXISTS ending", NONE);
            expect_nothing_to_remove(&mut connection);
        }
    }
}
