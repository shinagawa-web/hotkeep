use support::{Connection, array, on_connection, run, start_server};

const FAR: i64 = 5_000_000_000;

fn name(number: usize) -> String {
    format!("field{number}")
}

fn fill(connection: &mut Connection, key: &str, count: usize) {
    for number in 0..count {
        let line = format!("HSET {key} {} {number}", name(number));
        run(connection, &line, b":1\r\n");
    }
}

fn set_time(connection: &mut Connection, key: &str, number: usize) {
    let time = FAR + number as i64;
    let line = format!("HEXPIREAT {key} {time} FIELDS 1 {}", name(number));
    run(connection, &line, b"*1\r\n:1\r\n");
}

fn expect_time(connection: &mut Connection, key: &str, number: usize, has_time: bool) {
    let time = if has_time { FAR + number as i64 } else { -1 };
    let line = format!("HEXPIRETIME {key} FIELDS 1 {}", name(number));
    run(connection, &line, format!("*1\r\n:{time}\r\n").as_bytes());
    let value = number.to_string();
    let reply = format!("${}\r\n{value}\r\n", value.len());
    let line = format!("HGET {key} {}", name(number));
    run(connection, &line, reply.as_bytes());
}

#[test]
fn times_stay_with_their_fields() {
    on_connection(|connection| {
        fill(connection, "mixed", 10);
        for number in [7, 2, 9, 4] {
            set_time(connection, "mixed", number);
        }
        for number in [4, 0, 8] {
            let line = format!("HDEL mixed {}", name(number));
            run(connection, &line, b":1\r\n");
        }
        for number in [1, 2, 3, 5, 6, 7, 9] {
            expect_time(connection, "mixed", number, [2, 7, 9].contains(&number));
        }
        run(connection, "HSET mixed new 1", b":1\r\n");
        run(connection, "HTTL mixed FIELDS 1 new", b"*1\r\n:-1\r\n");
        run(connection, "HLEN mixed", b":8\r\n");
    });
}

#[test]
fn a_time_changes_and_goes_away() {
    on_connection(|connection| {
        fill(connection, "changes", 3);
        set_time(connection, "changes", 1);
        set_time(connection, "changes", 0);
        run(
            connection,
            "HEXPIREAT changes 6000000000 FIELDS 1 field0",
            b"*1\r\n:1\r\n",
        );
        run(
            connection,
            "HEXPIRETIME changes FIELDS 3 field0 field1 field2",
            b"*3\r\n:6000000000\r\n:5000000001\r\n:-1\r\n",
        );
        for number in [0, 1] {
            let line = format!("HPERSIST changes FIELDS 1 {}", name(number));
            run(connection, &line, b"*1\r\n:1\r\n");
        }
        for number in 0..3 {
            expect_time(connection, "changes", number, false);
        }
        run(connection, "HSET changes field1 longer", b":0\r\n");
        run(connection, "HGET changes field1", b"$6\r\nlonger\r\n");
    });
}

#[test]
fn times_stay_when_a_hash_becomes_large() {
    on_connection(|connection| {
        for key in ["many", "long"] {
            fill(connection, key, 64);
            set_time(connection, key, 0);
            set_time(connection, key, 63);
        }
        run(connection, "HSET many more 1", b":1\r\n");
        let long = "x".repeat(500);
        run(connection, &format!("HSET long more {long}"), b":1\r\n");
        for key in ["many", "long"] {
            for number in [0, 1, 62, 63] {
                expect_time(connection, key, number, number % 63 == 0);
            }
        }
    });
}

#[test]
fn a_hash_of_many_fields_takes_a_time() {
    on_connection(|connection| {
        fill(connection, "wide", 100);
        set_time(connection, "wide", 50);
        expect_time(connection, "wide", 50, true);
        expect_time(connection, "wide", 51, false);
    });
}

#[test]
fn past_fields_leave_the_others() {
    on_connection(|connection| {
        fill(connection, "past", 5);
        set_time(connection, "past", 4);
        for number in [1, 3] {
            let line = format!("HPEXPIRE past 20 FIELDS 1 {}", name(number));
            run(connection, &line, b"*1\r\n:1\r\n");
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let left = ["field0", "0", "field2", "2", "field4", "4"];
        run(connection, "HGETALL past", &array(&left));
        expect_time(connection, "past", 4, true);
    });
}

#[test]
fn saved_and_copied_hashes_keep_their_times() {
    let server = start_server();
    let mut connection = server.connect("before: ");
    fill(&mut connection, "saved", 5);
    set_time(&mut connection, "saved", 3);
    run(&mut connection, "COPY saved copy", b":1\r\n");
    run(&mut connection, "SAVE", b"+OK\r\n");
    server.start_again();
    let mut connection = server.connect("after: ");
    for key in ["saved", "copy"] {
        for number in 0..5 {
            expect_time(&mut connection, key, number, number == 3);
        }
    }
}
