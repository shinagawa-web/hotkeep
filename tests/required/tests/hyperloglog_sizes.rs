use support::{Connection, on_connection, request, run};

const OK: &[u8] = b"+OK\r\n";
const ONE: &[u8] = b":1\r\n";
const RARE: [usize; 11] = [
    8695, 10580, 34094, 35003, 41505, 63556, 68472, 74088, 107384, 114715, 115332,
];

fn add_shared(connection: &mut Connection, key: &str) {
    let elements: Vec<_> = (0..700).map(|number| format!("shared-{number}")).collect();
    let mut words = vec![b"PFADD".as_slice(), key.as_bytes()];
    words.extend(elements.iter().map(String::as_bytes));
    connection.send(&request(&words));
    assert_eq!(connection.receive_exactly(ONE.len()), ONE);
}

fn count(connection: &mut Connection, keys: &str) -> Vec<u8> {
    connection.send(format!("PFCOUNT {keys}\r\n").as_bytes());
    let mut reply = Vec::new();
    while !reply.ends_with(b"\n") {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

#[test]
fn values_with_the_same_elements_are_merged_into_the_same_count() {
    on_connection(|connection| {
        add_shared(connection, "shared-a");
        add_shared(connection, "shared-b");
        let single = count(connection, "shared-a");
        assert_eq!(count(connection, "shared-a shared-b"), single);
        run(connection, "PFMERGE shared-c shared-a shared-b", OK);
        assert_eq!(count(connection, "shared-c"), single);
    });
}

#[test]
fn elements_with_rare_hashes_count_as_one() {
    on_connection(|connection| {
        for number in RARE {
            println!("member-{number}");
            run(
                connection,
                &format!("PFADD rare-{number} member-{number}"),
                ONE,
            );
            run(connection, &format!("PFCOUNT rare-{number}"), ONE);
        }
    });
}
