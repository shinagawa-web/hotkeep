use support::{Connection, bulk, exchange, on_connection, request};

const NUMBERS: [(&str, &str); 6] = [
    ("2.68220901489e-6", "2.68220901489e-6"),
    ("-1.5e-7", "-1.5e-7"),
    ("1e20", "1e+20"),
    ("0.5", "0.5"),
    ("0.001", "0.001"),
    ("3", "3"),
];

fn hello_3(connection: &mut Connection) {
    connection.send(&[request(&[b"HELLO", b"3"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check(connection: &mut Connection, number: &str, reply: &[u8]) {
    let script = format!("return {{double={number}}}");
    println!("{script}");
    exchange(
        connection,
        &request(&[b"EVAL", script.as_bytes(), b"0"]),
        reply,
    );
}

#[test]
fn small_and_large_doubles_have_an_exponent() {
    on_connection(|connection| {
        for (number, shown) in NUMBERS {
            check(connection, number, &bulk(shown.as_bytes()));
        }
        hello_3(connection);
        for (number, shown) in NUMBERS {
            check(connection, number, format!(",{shown}\r\n").as_bytes());
        }
    });
}
