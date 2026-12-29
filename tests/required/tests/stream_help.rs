use support::{OK, check, on_connection, run};

const XGROUP: [&str; 17] = [
    "XGROUP <subcommand> [<arg> [value] [opt] ...]. Subcommands are:",
    "CREATE <key> <groupname> <id|$> [option]",
    "    Create a new consumer group. Options are:",
    "    * MKSTREAM",
    "      Create the empty stream if it does not exist.",
    "    * ENTRIESREAD entries_read",
    "      Set the group's entries_read counter (internal use).",
    "CREATECONSUMER <key> <groupname> <consumer>",
    "    Create a new consumer in the specified group.",
    "DELCONSUMER <key> <groupname> <consumer>",
    "    Remove the specified consumer.",
    "DESTROY <key> <groupname>",
    "    Remove the specified group.",
    "SETID <key> <groupname> <id|$> [ENTRIESREAD entries_read]",
    "    Set the current group ID and entries_read counter.",
    "HELP",
    "    Print this help.",
];
const XINFO: [&str; 9] = [
    "XINFO <subcommand> [<arg> [value] [opt] ...]. Subcommands are:",
    "CONSUMERS <key> <groupname>",
    "    Show consumers of <groupname>.",
    "GROUPS <key>",
    "    Show the stream consumer groups.",
    "STREAM <key> [FULL [COUNT <count>]",
    "    Show information about the stream.",
    "HELP",
    "    Print this help.",
];

fn check_help(command: &str, lines: &[&str]) {
    let mut reply = format!("*{}\r\n", lines.len());
    for line in lines {
        reply += &format!("+{line}\r\n");
    }
    on_connection(|connection| {
        run(connection, &format!("{command} HELP"), reply.as_bytes());
        run(connection, &format!("{command} help"), reply.as_bytes());
    });
}

#[test]
fn xgroup_help() {
    check_help("XGROUP", &XGROUP);
}

#[test]
fn xinfo_help() {
    check_help("XINFO", &XINFO);
}

#[test]
fn xgroup_help_with_an_argument() {
    check(&[(
        "XGROUP HELP a",
        b"-ERR wrong number of arguments for 'xgroup|help' command\r\n",
    )]);
}

#[test]
fn xinfo_help_with_an_argument() {
    check(&[(
        "XINFO HELP a",
        b"-ERR wrong number of arguments for 'xinfo|help' command\r\n",
    )]);
}

#[test]
fn xautoclaim_with_a_large_count() {
    on_connection(|connection| {
        run(connection, "XGROUP CREATE stream group $ MKSTREAM", OK);
        for count in [
            "8070450532247928833",
            "576460752303423488",
            "9223372036854775807",
        ] {
            println!("{count}");
            run(
                connection,
                &format!("XAUTOCLAIM stream group name 0 0 COUNT {count}"),
                b"-ERR COUNT must be > 0\r\n",
            );
        }
    });
}
