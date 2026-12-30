use support::{Connection, array, request, run, start_server};

const TOP: &[u8] = b"XGROUP <subcommand> [<arg> [value] [opt] ...]. Subcommands are:";

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn skip_reply(connection: &mut Connection) {
    let line = read_line(connection);
    let length = line[1..].parse::<usize>();
    match (&line[..1], length) {
        ("$", Ok(length)) => drop(connection.receive_exactly(length + 2)),
        ("*", Ok(length)) => (0..length).for_each(|_| skip_reply(connection)),
        ("-", _) => panic!("an error: {line}"),
        _ => {}
    }
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn count_changes(connection: &mut Connection) -> i64 {
    send(connection, "INFO persistence");
    let length = read_line(connection)[1..].parse::<usize>().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("rdb_changes_since_last_save:"));
    count.unwrap().parse().unwrap()
}

fn check_changes(steps: &[(&str, i64)]) {
    let server = start_server();
    let mut connection = server.connect("");
    for (line, wanted) in steps {
        let before = count_changes(&mut connection);
        send(&mut connection, line);
        skip_reply(&mut connection);
        let changes = count_changes(&mut connection) - before;
        assert_eq!(changes, *wanted, "changes of {line}");
    }
}

fn check_names(more: &str, steps: &[(&str, &[&str])]) {
    let server = start_server();
    let mut connection = server.connect("");
    let line = format!("ZADD set 0 h 1 b 1 c 2 e 3 k 3 m{more}");
    let added = line.split(' ').count() / 2 - 1;
    run(&mut connection, &line, format!(":{added}\r\n").as_bytes());
    for (line, names) in steps {
        run(&mut connection, line, &array(names));
    }
}

const FORWARD: &[(&str, &[&str])] = &[
    ("ZRANGEBYLEX set [b [m", &["h", "b", "c", "e", "k", "m"]),
    ("ZRANGEBYLEX set [c [h", &["h", "b", "c", "e"]),
    ("ZRANGEBYLEX set (h +", &["k", "m"]),
    ("ZRANGEBYLEX set [i [j", &[]),
    ("ZRANGEBYLEX set [n +", &[]),
    ("ZRANGEBYLEX set - (h", &[]),
    ("ZRANGEBYLEX set [c [h LIMIT 1 2", &["b", "c"]),
    ("ZRANGEBYLEX set [c [h LIMIT 9 2", &[]),
    ("ZRANGE set [c [h BYLEX", &["h", "b", "c", "e"]),
];

const BACKWARD: &[(&str, &[&str])] = &[
    ("ZREVRANGEBYLEX set [m [b", &["m", "k", "e", "c", "b", "h"]),
    ("ZREVRANGEBYLEX set [h [c", &["e", "c"]),
    ("ZREVRANGEBYLEX set [h [c LIMIT 1 5", &["c"]),
    ("ZREVRANGEBYLEX set + [n", &[]),
    ("ZREVRANGEBYLEX set (h -", &[]),
    ("ZRANGE set [h [c BYLEX REV", &["e", "c"]),
];

#[test]
fn a_read_only_script_shows_the_help_of_xgroup() {
    let server = start_server();
    let mut connection = server.connect("");
    let script = b"return redis.call('XGROUP', 'HELP')[1]";
    let top = [b"+", TOP, b"\r\n"].concat();
    connection.send(&request(&[b"EVAL_RO", script, b"0"]));
    connection.expect_reply(&top);
}

#[test]
fn names_of_mixed_scores_are_read_forward() {
    check_names("", FORWARD);
    check_names(
        " 4 d",
        &[
            ("ZRANGEBYLEX set [c [k", &["h", "b", "c", "e", "k"]),
            ("ZRANGEBYLEX set [c [k LIMIT 6 1", &["d"]),
            ("ZRANGEBYLEX set [e [m", &[]),
        ],
    );
}

#[test]
fn names_of_mixed_scores_are_read_backward() {
    check_names("", BACKWARD);
}

#[test]
fn names_of_mixed_scores_are_read_in_a_large_set() {
    let long = "x".repeat(300);
    let steps: &[(&str, &[&str])] = &[
        ("ZRANGEBYLEX set [c [h", &["h", "b", "c", "e"]),
        ("ZRANGEBYLEX set (h +", &["k", "m", &long]),
        ("ZRANGEBYLEX set [i [j", &[]),
        ("ZRANGEBYLEX set [c [h LIMIT 1 2", &["b", "c"]),
        ("ZREVRANGEBYLEX set [h [c", &["e", "c"]),
        ("ZREVRANGEBYLEX set + [d", &[&long, "m", "k", "e"]),
        ("ZREVRANGEBYLEX set [h [c LIMIT 1 5", &["c"]),
    ];
    check_names(&format!(" 4 {long}"), steps);
}

#[test]
fn names_of_mixed_scores_are_counted_stored_and_removed() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "ZADD set 0 h 1 b 1 c 2 e 3 k", b":5\r\n");
    run(&mut connection, "ZLEXCOUNT set [i [j", b":0\r\n");
    run(&mut connection, "ZLEXCOUNT set [c [h", b":4\r\n");
    run(
        &mut connection,
        "ZRANGESTORE to set [h [c BYLEX REV",
        b":2\r\n",
    );
    run(&mut connection, "ZRANGE to 0 -1", &array(&["c", "e"]));
    run(&mut connection, "ZREMRANGEBYLEX set [i [j", b":0\r\n");
    run(&mut connection, "ZREMRANGEBYLEX set (h [k", b":1\r\n");
    run(
        &mut connection,
        "ZRANGE set 0 -1",
        &array(&["h", "b", "c", "e"]),
    );
}

#[test]
fn each_value_of_a_list_or_set_is_a_change() {
    check_changes(&[
        ("RPUSH list a b c d e f g", 7),
        ("LPUSH list x y", 2),
        ("LPOP list 2", 2),
        ("RPOP list 0", 0),
        ("LTRIM list 2 -1", 2),
        ("LTRIM list 0 -1", 0),
        ("LSET list 0 z", 1),
        ("LMOVE list other LEFT RIGHT", 1),
        ("LMOVE list list LEFT RIGHT", 1),
        ("RPOPLPUSH list other", 1),
        ("BLPOP list 1", 1),
        ("RPOP list 5", 2),
        ("RPUSH numbers 3 1 2", 3),
        ("SORT numbers STORE sorted", 3),
        ("SADD set a b c d", 4),
        ("SADD set a e", 1),
        ("SREM set a b nope", 2),
        ("SREM set nope", 0),
        ("SMOVE set moved c", 2),
        ("SPOP set 5", 2),
    ]);
}

#[test]
fn each_field_of_a_hash_is_a_change() {
    check_changes(&[
        ("HSET hash a 1 b 2 c 3", 3),
        ("HSET hash a 1 d 4", 2),
        ("HMSET hash a 1 b 1", 2),
        ("HSETNX hash a 1", 0),
        ("HINCRBY hash a 1", 1),
        ("HINCRBY new a 1", 1),
        ("HINCRBYFLOAT hash a 1.5", 1),
        ("HEXPIRE hash 100 FIELDS 3 a b nope", 2),
        ("HPERSIST hash FIELDS 2 a c", 1),
        ("HGETEX hash EX 100 FIELDS 2 a b", 2),
        ("HGETEX hash FIELDS 2 a b", 0),
        ("HSETEX hash EX 100 FIELDS 2 a 1 b 2", 2),
        ("HDEL hash a b nope", 2),
        ("HGETDEL hash FIELDS 2 c d", 2),
        ("PHSET paths a/b FIELDS 2 f 1 g 2", 2),
        ("PHMSET paths a/b FIELDS 2 f 1 g 2 q FIELDS 1 z 1", 3),
        ("PHSET paths a/b FNX FIELDS 1 f 1", 0),
        ("PHDEL paths a/b FIELDS 2 f g", 2),
        ("PHPATHDEL paths q", 1),
    ]);
}

#[test]
fn each_member_of_a_sorted_set_and_entry_of_a_stream_is_a_change() {
    check_changes(&[
        ("ZADD set 1 a 2 b 3 c 4 d 5 e 6 f 7 g", 7),
        ("ZADD set 1 a", 0),
        ("ZADD set 2 a 9 h", 2),
        ("ZREM set a nope", 1),
        ("ZPOPMIN set 2", 2),
        ("ZREMRANGEBYRANK set 0 1", 2),
        ("ZREMRANGEBYSCORE set 6 7", 2),
        ("ZREMRANGEBYLEX set - +", 1),
        ("XADD stream 1-1 a 1", 1),
        ("XADD stream 2-1 a 1", 1),
        ("XADD stream 3-1 a 1", 1),
        ("XTRIM stream MAXLEN 1", 2),
        ("XGROUP CREATE new group 0 MKSTREAM", 1),
    ]);
}

#[test]
fn each_changed_bit_field_and_register_is_a_change() {
    check_changes(&[
        ("SETBIT bits 1 0", 1),
        ("SETBIT bits 1 0", 0),
        ("SETBIT bits 1 1", 1),
        ("SETBIT bits 100 0", 1),
        ("BITFIELD fields SET u8 0 0 GET u8 0 SET u8 8 0", 2),
        ("BITFIELD fields SET u8 0 1 SET u8 8 0 INCRBY u8 0 1", 2),
        ("BITFIELD fields SET u8 0 2", 0),
        ("PFADD empty", 1),
        ("PFADD empty", 0),
        ("PFADD log a b c", 4),
        ("PFADD log a", 0),
    ]);
}

#[test]
fn a_moved_key_is_one_change_and_each_emptied_key_too() {
    check_changes(&[
        ("SET a 1", 1),
        ("RENAME a b", 1),
        ("COPY b c", 1),
        ("COPY b c REPLACE", 1),
        ("RENAME b c", 1),
        ("RENAMENX c d", 1),
        ("MOVE d 1", 1),
        ("SWAPDB 0 1", 1),
        ("SWAPDB 0 0", 1),
        ("MSET a 1 b 2 c 3", 3),
        ("FLUSHDB", 4),
        ("FLUSHDB", 0),
    ]);
}

#[test]
fn a_watched_key_does_not_add_to_the_changes_of_flushdb() {
    check_changes(&[
        ("MSET a 1 b 2", 2),
        ("WATCH a b", 0),
        ("SWAPDB 0 1", 1),
        ("SWAPDB 0 1", 1),
        ("FLUSHDB", 2),
    ]);
}
