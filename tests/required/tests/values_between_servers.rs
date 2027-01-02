use support::{Connection, OK, exchange, on_connection, request, run};

const END_LENGTH: usize = 10;
const VERSION_OF_HOTKEEP: [u8; 2] = 11_u16.to_le_bytes();

struct Dumped {
    key: &'static str,
    of_valkey: &'static [u8],
    of_hotkeep: &'static [u8],
    reads: &'static [(&'static str, &'static [u8])],
}

// A value of each type and encoding, as Valkey 9.2.2 and as hotkeep dump it.
// The value that is too large to be shown here has no bytes of hotkeep.
const VALUES: &[Dumped] = &[
    Dumped {
        key: "text",
        of_valkey: b"\0\x05valueQ\0'\x03\xb5\xda\xa2g\x15\x13",
        of_hotkeep: b"\0\x05value\x0b\0\xe8)|K<5r\xe7",
        reads: &[("GET text", b"$5\r\nvalue\r\n")],
    },
    Dumped {
        key: "byte",
        of_valkey: b"\0\xc0\xf9Q\0\xf8\xd3\xa5\xd2\xb4o\xcc\xd6",
        of_hotkeep: b"\0\xc0\xf9\x0b\x007\xf9lC*=\xab\"",
        reads: &[("GET byte", b"$2\r\n-7\r\n")],
    },
    Dumped {
        key: "short",
        of_valkey: b"\0\xc1,\x01Q\x003\xb7\x15\x10\x06O\xd2m",
        of_hotkeep: b"\0\xc1,\x01\x0b\0\xfc\x9d\xdc\x81\x98\x1d\xb5\x99",
        reads: &[("GET short", b"$3\r\n300\r\n")],
    },
    Dumped {
        key: "whole",
        of_valkey: b"\0\xc2p\x11\x01\0Q\0\xa7Q|\x1c\xf6\xfd\x1b\xd8",
        of_hotkeep: b"\0\xc2p\x11\x01\0\x0b\0h{\xb5\x8dh\xaf|,",
        reads: &[("GET whole", b"$5\r\n70000\r\n")],
    },
    Dumped {
        key: "packed",
        of_valkey: b"\0\xc3\n@P\x02aba\xe0B\x01\x01abQ\x002h+\xec\xd2\x13*8",
        of_hotkeep: b"\0@Pabababababababababababababababababababababababababababababababababab\
          abababababab\x0b\0\x8d\x83\xa5&\xe4ms4",
        reads: &[(
            "GET packed",
            b"$80\r\nababababababababababababababababababababababababababababababababa\
                  bababababababab\r\n",
        )],
    },
    Dumped {
        key: "list",
        of_valkey: b"\x12\x01\x02\x0f\x0f\0\0\0\x03\0\x81a\x02\x01\x01\x81b\x02\xffQ\x006\xb6\
          \xd7\xae\x88C\x95a",
        of_hotkeep: b"\x01\x03\x01a\xc0\x01\x01b\x0b\0\x80\x99\xfb\xddK\xfc\x08\xd8",
        reads: &[(
            "LRANGE list 0 -1",
            b"*3\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n",
        )],
    },
    Dumped {
        key: "nodes",
        of_valkey: b"\x12\x03\x02\x11\x11\0\0\0\x03\0\x81a\x02\x01\x01\xf2\x90\xee\xfe\x04\
          \xff\x02\x17\x17\0\0\0\x03\0\xc1,\x02\xf4\0\xf2\x05*\x01\0\0\0\t\x81b\
          \x02\xff\x02\x10\x10\0\0\0\x02\0\x81c\x02\xf3Na\xbc\0\x05\xffQ\0[*]\xa1\
          \xe4\xc0L\x92",
        of_hotkeep: b"\x01\x08\x01a\xc0\x01\xc2\x90\xee\xfe\xff\xc1,\x01\n5000000000\x01b\x01c\
          \xc2Na\xbc\0\x0b\0\x888k\x9b5\x85og",
        reads: &[(
            "LRANGE nodes 0 -1",
            b"*8\r\n$1\r\na\r\n$1\r\n1\r\n$6\r\n-70000\r\n$3\r\n300\r\n$10\r\n50000000\
                  00\r\n$1\r\nb\r\n$1\r\nc\r\n$8\r\n12345678\r\n",
        )],
    },
    Dumped {
        key: "large_node",
        of_valkey: b"\x12\x03\x02\n\n\0\0\0\x01\0\x81x\x02\xff\x01\xc3@yg\x10\x02yzy\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\x01\xe0\xff\
          \x01\xe0\xda\x01\x01yz\x02\n\n\0\0\0\x01\0\x81w\x02\xffQ\0\xff\x1d\x98U\
          \x95\xb0\"\"",
        of_hotkeep: b"",
        reads: &[("LRANGE large_node 2 2", b"*1\r\n$1\r\nw\r\n")],
    },
    Dumped {
        key: "numbers",
        of_valkey: b"\x0b\x0e\x02\0\0\0\x03\0\0\0\x01\0\x02\0\x03\0Q\0\x03\xf7(\0\x0e\xa3\xc3\
          f",
        of_hotkeep: b"\x02\x03\xc0\x01\xc0\x02\xc0\x03\x0b\0D\x06\xc7\xa0\xef\x9b\xfa\xd5",
        reads: &[("SORT numbers", b"*3\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n")],
    },
    Dumped {
        key: "wide",
        of_valkey: b"\x0b \x08\0\0\0\x03\0\0\0\x01\0\0\0\0\0\0\0p\x11\x01\0\0\0\0\0\0\xf2\x05\
          *\x01\0\0\0Q\0\x87\x1b\xc5I\x89:T\xa3",
        of_hotkeep: b"\x02\x03\xc0\x01\xc2p\x11\x01\0\n5000000000\x0b\0Q\xa1Z\xfb\xfe\x03\xe0 ",
        reads: &[(
            "SORT wide",
            b"*3\r\n$1\r\n1\r\n$5\r\n70000\r\n$10\r\n5000000000\r\n",
        )],
    },
    Dumped {
        key: "names",
        of_valkey: b"\x14\x0f\x0f\0\0\0\x03\0\x81a\x02\x81b\x02\x07\x01\xffQ\0\xa5_\xc0\x89p\
          \x88p.",
        of_hotkeep: b"\x02\x03\x01a\x01b\xc0\x07\x0b\0\x18\x95a\xda\x1f\xcc\x03\xc1",
        reads: &[(
            "SORT names ALPHA",
            b"*3\r\n$1\r\n7\r\n$1\r\na\r\n$1\r\nb\r\n",
        )],
    },
    Dumped {
        key: "table",
        of_valkey: b"\x02\x05\x01a\x01b\x01c\xc0\x04\x01eQ\0p\xb3N\r[\xd2C\xa7",
        of_hotkeep: b"\x02\x05\x01a\x01b\x01c\xc0\x04\x01e\x0b\0\xbf\x99\x87\x9c\xc5\x80$S",
        reads: &[(
            "SORT table ALPHA",
            b"*5\r\n$1\r\n4\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\ne\r\n",
        )],
    },
    Dumped {
        key: "fields",
        of_valkey: b"\x10\x13\x13\0\0\0\x04\0\x81a\x02\x01\x01\x81b\x02\x82xy\x03\xffQ\0\xcb\
          \n\x92q\x15\xf2\xfc\x9d",
        of_hotkeep: b"\x04\x02\x01a\xc0\x01\x01b\x02xy\x0b\0\xa0%\x9al\xbajU\x81",
        reads: &[("HMGET fields a b", b"*2\r\n$1\r\n1\r\n$2\r\nxy\r\n")],
    },
    Dumped {
        key: "hash",
        of_valkey: b"\x04\x04\x01a\xc0\x01\x01b\xc0\x02\x01c\xc0\x03\x01d\xc0\x04Q\0\xce\xce1\
          t\x86\x0b\xe3[",
        of_hotkeep: b"\x04\x04\x01a\xc0\x01\x01b\xc0\x02\x01c\xc0\x03\x01d\xc0\x04\x0b\0\x01\
          \xe4\xf8\xe5\x18Y\x84\xaf",
        reads: &[(
            "HMGET hash a b c d",
            b"*4\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n$1\r\n4\r\n",
        )],
    },
    Dumped {
        key: "expiring",
        of_valkey: b"\x16\x02\x01a\xc0\x01\0@\x94R\xa3\x03\0\0\x01b\xc0\x02\xff\xff\xff\xff\
          \xff\xff\xff\xffQ\0\xbe\x17R\xde\xb6\xfc\xc2G",
        of_hotkeep: b"\x16\x02\x01a\xc0\x01\0@\x94R\xa3\x03\0\0\x01b\xc0\x02\xff\xff\xff\xff\
          \xff\xff\xff\xff\x0b\0q=\x9bO(\xae\xa5\xb3",
        reads: &[(
            "HPEXPIRETIME expiring FIELDS 2 a b",
            b"*2\r\n:4000000000000\r\n:-1\r\n",
        )],
    },
    Dumped {
        key: "scores",
        of_valkey: b"\x11\x1d\x1d\0\0\0\x06\0\x81c\x02\x84-inf\x05\x81a\x02\x01\x01\x81b\x02\
          \x832.5\x04\xffQ\0\x9fgGy\x82\xd2\xbc@",
        of_hotkeep: b"\x05\x03\x01c\0\0\0\0\0\0\xf0\xff\x01a\0\0\0\0\0\0\xf0?\x01b\0\0\0\0\0\0\
          \x04@\x0b\0$iV\xd3rH\xdc\xec",
        reads: &[(
            "ZRANGE scores 0 -1 WITHSCORES",
            b"*6\r\n$1\r\nc\r\n$4\r\n-inf\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$3\r\n2.\
                  5\r\n",
        )],
    },
    Dumped {
        key: "skips",
        of_valkey: b"\x05\x05\x01d\0\0\0\0\0\0\xf0\x7f\x01b\0\0\0\0\0\0\x04@\x01a\0\0\0\0\0\0\
          \xf0?\x01e\x9a\x99\x99\x99\x99\x99\xb9?\x01c\0\0\0\0\0\0\xf0\xffQ\0\xb4\
          \x02\xaa.\0\xce\xc1~",
        of_hotkeep: b"\x05\x05\x01c\0\0\0\0\0\0\xf0\xff\x01e\x9a\x99\x99\x99\x99\x99\xb9?\x01a\
          \0\0\0\0\0\0\xf0?\x01b\0\0\0\0\0\0\x04@\x01d\0\0\0\0\0\0\xf0\x7f\x0b\0\
          \x15\x05\x91z\xc2\x89\xfe{",
        reads: &[(
            "ZRANGE skips 0 -1 WITHSCORES",
            b"*10\r\n$1\r\nc\r\n$4\r\n-inf\r\n$1\r\ne\r\n$3\r\n0.1\r\n$1\r\na\r\n$1\r\
                  \n1\r\n$1\r\nb\r\n$3\r\n2.5\r\n$1\r\nd\r\n$3\r\ninf\r\n",
        )],
    },
    Dumped {
        key: "stream",
        of_valkey: b"\x15\x02\x10\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\xc38=\x12=\0\0\0\x19\0\
          \x02\x01\x01\x01\x02\x01\x81a\x02\x81b\x02\0 \t\0\0 \x01@\x11\x02\x05\
          \x01\x03`\t\x02\x03\x01\x04 \x0b@\x13\x01\xdf\xff +\x07\x81c\x02\x05\x01\
          \x06\x01\xff\x10\0\0\0\0\0\0\0\x03\0\0\0\0\0\0\0\0\x1d\x1d\0\0\0\n\0\x01\
          \x01\0\x01\x01\x01\x81a\x02\0\x01\x02\x01\0\x01\0\x01\x81x\x02\x04\x01\
          \xff\x03\x03\0\x01\x01\x01\x02\x04\x01\x01g\x02\0\x81\xff\xff\xff\xff\
          \xff\xff\xff\xff\x02\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\xb6\xf3\xb5\xd4\
          \xa2\x01\0\0\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\0\xb6\xf3\xb5\xd4\xa2\
          \x01\0\0\x01\x02\x03one\xb6\xf3\xb5\xd4\xa2\x01\0\0\xb6\xf3\xb5\xd4\xa2\
          \x01\0\0\x02\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x02\0\0\0\
          \0\0\0\0\0\x03two\xb6\xf3\xb5\xd4\xa2\x01\0\0\xff\xff\xff\xff\xff\xff\
          \xff\xff\0Q\0\xe9\xe5\xa8\xca.\x17q\x1b",
        of_hotkeep: b"\x15\x01\x10\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\x80\0\0\0BB\0\0\0\x1a\0\
          \x03\x01\0\x01\x02\x01\x81a\x02\x81b\x02\0\x01\x02\x01\0\x01\0\x01\x01\
          \x01\x02\x01\x05\x01\0\x01\x01\x01\xdf\xff\x02\x01\x01\x81c\x02\x05\x01\
          \x06\x01\0\x01\x02\x01\xdf\xff\x02\x01\x01\x81a\x02\x81x\x02\x06\x01\xff\
          \x03\x03\0\x01\x01\x01\x02\x04\x01\x01g\x02\0\x81\xff\xff\xff\xff\xff\
          \xff\xff\xff\x02\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\xb6\xf3\xb5\xd4\xa2\
          \x01\0\0\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\0\xb6\xf3\xb5\xd4\xa2\x01\0\
          \0\x01\x02\x03one\xb6\xf3\xb5\xd4\xa2\x01\0\0\xb6\xf3\xb5\xd4\xa2\x01\0\
          \0\x02\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\
          \0\0\x03two\xb6\xf3\xb5\xd4\xa2\x01\0\0\xff\xff\xff\xff\xff\xff\xff\xff\
          \0\x0b\0\x9bO\xcb\x80\xfc\0L\x8a",
        reads: &[
            (
                "XRANGE stream - +",
                b"*3\r\n*2\r\n$3\r\n1-1\r\n*4\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$1\r\n2\
                  \r\n*2\r\n$3\r\n2-0\r\n*2\r\n$1\r\nc\r\n$1\r\n5\r\n*2\r\n$3\r\n3-0\r\n*2\
                  \r\n$1\r\na\r\n$1\r\nx\r\n",
            ),
            (
                "XPENDING stream g",
                b"*4\r\n:2\r\n$3\r\n1-1\r\n$3\r\n2-0\r\n*1\r\n*2\r\n$3\r\none\r\n$1\r\n2\r\
                  \n",
            ),
        ],
    },
    Dumped {
        key: "empty_stream",
        of_valkey: b"\x15\0\0\x05\x05\0\0\x05\x05\x01\0Q\0\x9b\xc03\xed%\xcd\xaeR",
        of_hotkeep: b"\x15\0\0\x05\x05\0\0\x05\x05\x01\0\x0b\0T\xea\xfa|\xbb\x9f\xc9\xa6",
        reads: &[(
            "XADD empty_stream 5-5 a 1",
            b"-ERR The ID specified in XADD is equal or smaller than the target stream\
                  \x20top item\r\n",
        )],
    },
];

fn dump(connection: &mut Connection, key: &str) -> Vec<u8> {
    connection.send(&request(&[b"DUMP", key.as_bytes()]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let length = length.parse().unwrap();
    let dumped = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    dumped
}

fn restore(connection: &mut Connection, key: &str, dumped: &[u8]) {
    let words = [b"RESTORE", key.as_bytes(), b"0", dumped, b"REPLACE"];
    exchange(connection, &request(&words), OK);
}

fn expect_value(connection: &mut Connection, value: &Dumped, dumped: &[u8]) {
    restore(connection, value.key, dumped);
    for (line, reply) in value.reads {
        run(connection, line, reply);
    }
}

#[test]
fn values_of_valkey_are_read() {
    on_connection(|connection| {
        for value in VALUES {
            expect_value(connection, value, value.of_valkey);
        }
    });
}

#[test]
fn values_of_hotkeep_are_read() {
    on_connection(|connection| {
        for value in VALUES.iter().filter(|value| !value.of_hotkeep.is_empty()) {
            expect_value(connection, value, value.of_hotkeep);
        }
    });
}

#[test]
fn restored_values_are_dumped_again() {
    on_connection(|connection| {
        for value in VALUES {
            restore(connection, value.key, value.of_valkey);
            let dumped = dump(connection, value.key);
            let version = &dumped[dumped.len() - END_LENGTH..][..2];
            if version == VERSION_OF_HOTKEEP && !value.of_hotkeep.is_empty() {
                assert_eq!(dumped, value.of_hotkeep, "{}", value.key);
            }
            expect_value(connection, value, &dumped);
        }
    });
}
