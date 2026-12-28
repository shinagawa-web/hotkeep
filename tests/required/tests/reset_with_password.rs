use support::{Connection, MISSING, OK, get, on_connection, on_connections, require_password, run};

const RESET: &[u8] = b"+RESET\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NO_LOGIN: &[u8] = b"-NOAUTH Authentication required.\r\n";

fn with_password(exchanges: impl FnOnce(&mut Connection)) {
    require_password("secret");
    on_connection(exchanges);
}

#[test]
fn reset_before_the_login() {
    with_password(|connection| {
        run(connection, "RESET", RESET);
        run(connection, "reset", RESET);
        run(
            connection,
            "RESET text",
            b"-ERR wrong number of arguments for 'reset' command\r\n",
        );
        run(connection, "GET never-set", NO_LOGIN);
        run(connection, "AUTH secret", OK);
        get(connection, b"never-set", MISSING);
    });
}

#[test]
fn reset_ends_the_login() {
    with_password(|connection| {
        for _ in 0..2 {
            run(connection, "AUTH secret", OK);
            get(connection, b"never-set", MISSING);
            run(connection, "RESET", RESET);
            run(connection, "GET never-set", NO_LOGIN);
            run(connection, "PING", NO_LOGIN);
        }
    });
}

#[test]
fn reset_inside_a_transaction_ends_the_login() {
    with_password(|connection| {
        run(connection, "AUTH secret", OK);
        run(connection, "MULTI", OK);
        run(connection, "SET inside value", QUEUED);
        run(connection, "RESET", RESET);
        run(connection, "GET inside", NO_LOGIN);
        run(connection, "AUTH secret", OK);
        get(connection, b"inside", MISSING);
        run(connection, "EXEC", b"-ERR EXEC without MULTI\r\n");
    });
}

#[test]
fn reset_does_not_end_another_login() {
    require_password("secret");
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "AUTH secret", OK);
        run(second, "AUTH secret", OK);
        run(first, "RESET", RESET);
        run(first, "GET never-set", NO_LOGIN);
        get(second, b"never-set", MISSING);
    });
}

#[test]
fn information_before_the_login() {
    with_password(|connection| {
        for line in [
            "CLIENT GETNAME",
            "CLIENT ID",
            "CLIENT INFO",
            "CLIENT LIST",
            "CLIENT SETINFO LIB-NAME app",
            "CLIENT NO-EVICT on",
            "CLIENT NO-TOUCH on",
            "TIME",
            "LASTSAVE",
            "ACL WHOAMI",
            "MEMORY USAGE never-set",
            "CONFIG GET save",
            "COMMAND",
            "COMMAND COUNT",
            "COMMAND INFO get",
        ] {
            run(connection, line, NO_LOGIN);
        }
        run(connection, "AUTH secret", OK);
        run(connection, "ACL WHOAMI", b"$7\r\ndefault\r\n");
    });
}
