use support::{request, start_cluster};

#[test]
fn help_names_the_commands_that_move_slots() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("server: ");
    connection.send(&request(&[b"CLUSTER", b"HELP"]));
    connection.send(&request(&[b"ECHO", b"the end"]));
    let mut help = Vec::new();
    while !help.ends_with(b"$7\r\nthe end\r\n") {
        help.extend(connection.receive_exactly(1));
    }
    let help = String::from_utf8(help).unwrap();
    for start in [
        "+MIGRATESLOTS SLOTSRANGE ",
        "+CANCELSLOTMIGRATIONS",
        "+GETSLOTMIGRATIONS\r",
    ] {
        let count = help
            .lines()
            .filter(|line| format!("{line}\r").starts_with(start));
        assert_eq!(count.count(), 1, "{start:?} in {help}");
    }
}
