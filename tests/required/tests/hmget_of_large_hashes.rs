use support::{Connection, MISSING, bulk, exchange, key, on_connection, request, run};

const FIELDS: usize = 1000;
const TOGETHER: usize = 40;

fn fill(connection: &mut Connection, hash: &[u8]) {
    let fields: Vec<_> = (0..FIELDS).map(|number| key("field", number)).collect();
    let mut words = vec![&b"HSET"[..], hash];
    words.extend(fields.iter().flat_map(|field| [&field[..], &field[..]]));
    let reply = format!(":{FIELDS}\r\n");
    exchange(connection, &request(&words), reply.as_bytes());
}

fn hmget(connection: &mut Connection, hash: &[u8], numbers: &[usize]) {
    let fields: Vec<_> = numbers.iter().map(|number| key("field", *number)).collect();
    let mut words = vec![&b"HMGET"[..], hash];
    words.extend(fields.iter().map(|field| &field[..]));
    let mut reply = format!("*{}\r\n", numbers.len()).into_bytes();
    for (number, field) in numbers.iter().zip(&fields) {
        reply.extend(match *number < FIELDS {
            true => bulk(field),
            false => MISSING.to_vec(),
        });
    }
    exchange(connection, &request(&words), &reply);
}

#[test]
fn present_missing_and_repeated_fields() {
    on_connection(|connection| {
        fill(connection, b"plain");
        for start in (0..FIELDS).step_by(TOGETHER) {
            let numbers = start..start + TOGETHER;
            let numbers: Vec<_> = numbers
                .flat_map(|number| [number, FIELDS + number])
                .collect();
            hmget(connection, b"plain", &numbers);
        }
        hmget(connection, b"plain", &[7, 7, FIELDS, FIELDS, 7]);
    });
}

#[test]
fn fields_that_expire() {
    on_connection(|connection| {
        fill(connection, b"expiring");
        let expire = "HEXPIRE expiring 1000 FIELDS 2 field:3 field:5";
        run(connection, expire, b"*2\r\n:1\r\n:1\r\n");
        hmget(connection, b"expiring", &[3, FIELDS + 3, 4, 5, FIELDS + 5]);
    });
}
