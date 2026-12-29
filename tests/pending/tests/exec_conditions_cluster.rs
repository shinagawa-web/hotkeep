use support::{Connection, OK, request, run, start_cluster};

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

#[test]
fn keys_of_conditions_count_like_other_keys() {
    let servers = start_cluster(3);
    let mut shown = Vec::new();
    for changed in [false, true] {
        for queued in [&["PING"][..], &["GET {b}x"], &["GET {b}x", "GET {hello}x"]] {
            for conditions in [
                "",
                " NX foo",
                " NX {b}m",
                " NX hello",
                " NX {b}m NX hello",
                " NX {b}m NX foo",
                " WRONG",
                " NX foo WRONG",
                " XX {b}m",
            ] {
                let mut first = servers[0].connect("first: ");
                run(&mut first, "WATCH {b}w", OK);
                if changed {
                    run(&mut servers[0].connect("other: "), "SET {b}w 1", OK);
                }
                run(&mut first, "MULTI", OK);
                for line in queued {
                    ask(&mut first, line);
                }
                let reply = ask(&mut first, &format!("EXEC{conditions}"));
                shown.push(format!("{changed} {queued:?} [{conditions}] {reply}"));
            }
        }
    }
    panic!("REPLIES\n{}", shown.join("\n"));
}
