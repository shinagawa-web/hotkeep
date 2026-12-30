use support::{Connection, on_connection, request, run};

const ONE: &[u8] = b":1\r\n";

fn add(connection: &mut Connection, key: &str, elements: &[String]) {
    let mut words = vec![b"PFADD".as_slice(), key.as_bytes()];
    words.extend(elements.iter().map(String::as_bytes));
    connection.send(&request(&words));
    connection.receive_exactly(ONE.len());
}

fn count(connection: &mut Connection, key: &str) -> Vec<u8> {
    connection.send(&request(&[b"PFCOUNT", key.as_bytes()]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\n") {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn check_counted_between(size: usize, step: usize) {
    on_connection(|connection| {
        let (counted, whole) = (
            format!("counted-{size}-{step}"),
            format!("whole-{size}-{step}"),
        );
        for round in 0..4 {
            let elements: Vec<_> = (0..size + 60)
                .map(|number| format!("{round}-{number}"))
                .collect();
            add(connection, &counted, &elements[..size]);
            count(connection, &counted);
            for end in (size + step..=elements.len()).step_by(step) {
                println!("round {round}, {end} elements");
                add(connection, &counted, &elements[end - step..end]);
                add(connection, &whole, &elements[..end]);
                let expected = count(connection, &whole);
                assert_eq!(count(connection, &counted), expected);
                assert_eq!(count(connection, &counted), expected);
                run(connection, &format!("DEL {whole}"), ONE);
            }
            run(connection, &format!("DEL {counted}"), ONE);
        }
    });
}

#[test]
fn counts_of_small_values_between_additions() {
    check_counted_between(10, 1);
    check_counted_between(500, 7);
}

#[test]
fn counts_of_values_that_become_large() {
    check_counted_between(1000, 1);
    check_counted_between(1010, 20);
}

#[test]
fn counts_of_large_values_between_additions() {
    check_counted_between(2000, 1);
    check_counted_between(2000, 20);
}
