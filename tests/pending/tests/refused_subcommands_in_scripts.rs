use support::{exchange, on_connection, request};

const NOT_ALLOWED: &str = "ERR This Valkey command is not allowed from script";
const WRONG_NUMBER: &str = "ERR Wrong number of args calling command from script";

fn check(line: &str, error: &str) {
    println!("{line}");
    let script = b"return redis.pcall(unpack(ARGV)).err";
    let mut words = vec![&b"EVAL"[..], script, b"0"];
    words.extend(line.split(' ').map(str::as_bytes));
    let reply = format!("${}\r\n{error}\r\n", error.len());
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

#[test]
fn only_unknown_subcommands_are_named() {
    for name in [
        "ACL", "CLIENT", "CONFIG", "FUNCTION", "LATENCY", "MODULE", "SCRIPT",
    ] {
        let error = format!("ERR unknown subcommand 'a'. Try {name} HELP.");
        check(&format!("{name} a"), &error);
        check(&format!("{} a b", name.to_lowercase()), &error);
    }
}

#[test]
fn errors_of_calls_have_a_place() {
    on_connection(|connection| {
        let eval = request(&[b"EVAL", b"return redis.call('client', 'a')", b"0"]);
        let reply = b"-ERR unknown subcommand 'a'. Try CLIENT HELP. script: on @user_script:1.\r\n";
        exchange(connection, &eval, reply);
    });
    for line in [
        "client id",
        "client info",
        "client list",
        "client kill a",
        "client pause 1",
        "client reply on",
        "client trackinginfo",
        "config get maxmemory",
        "config set maxmemory 0",
        "config rewrite",
        "config resetstat",
        "acl whoami",
        "acl list",
        "acl setuser a",
        "function stats",
        "script flush",
        "script debug no",
        "latency latest",
        "latency graph a",
        "module list",
        "module load a",
    ] {
        check(line, NOT_ALLOWED);
    }
    for line in [
        "client",
        "client id a",
        "config",
        "config get",
        "acl",
        "acl whoami a",
        "function dump a",
        "script load",
    ] {
        check(line, WRONG_NUMBER);
    }
}
