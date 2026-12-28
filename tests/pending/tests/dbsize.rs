use support::{MISSING, OK, exchange, key, on_connection, request, run, set_many};

const ONE: &[u8] = b":1\r\n";
const MANY: usize = 5000;

#[test]
fn counts_the_keys() {
    on_connection(|connection| {
        for (line, reply, size) in [
            ("DBSIZE", b":0\r\n".as_slice(), 0),
            ("SET string value", OK, 1),
            ("SET string other EX 5000", OK, 1),
            ("HSET hash a 1 b 2", b":2\r\n", 2),
            ("RPUSH list a b", b":2\r\n", 3),
            ("SADD set a b", b":2\r\n", 4),
            ("ZADD zset 1 a 2 b", b":2\r\n", 5),
            ("GET missing", MISSING, 5),
            ("RENAME string text", OK, 5),
            ("RENAME text text", OK, 5),
            ("COPY list list-2", ONE, 6),
            ("COPY list list-2 REPLACE", ONE, 6),
            ("RENAME list-2 list", OK, 5),
            ("RENAMENX list list-2", ONE, 5),
            ("LPOP list-2", b"$1\r\na\r\n", 5),
            ("LPOP list-2", b"$1\r\nb\r\n", 4),
            ("EXPIREAT hash 1", ONE, 3),
            ("DEL set missing", ONE, 2),
            ("MSET a 1 b 2 a 3", OK, 4),
            ("dbsize", b":4\r\n", 4),
        ] {
            run(connection, line, reply);
            run(connection, "DBSIZE", format!(":{size}\r\n").as_bytes());
        }
        set_many(connection, "many", 0..MANY, 10);
        run(
            connection,
            "DBSIZE",
            format!(":{}\r\n", MANY + 4).as_bytes(),
        );
        let names: Vec<_> = (0..MANY).map(|number| key("many", number)).collect();
        let mut words = vec![b"DEL".as_slice()];
        words.extend(names.iter().map(Vec::as_slice));
        exchange(
            connection,
            &request(&words),
            format!(":{MANY}\r\n").as_bytes(),
        );
        run(connection, "DBSIZE", b":4\r\n");
    });
}
