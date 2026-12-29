use support::{Connection, MISSING, OK, array, bulk, on_connection, request, run};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn fill(connection: &mut Connection, key: &str) {
    let line = format!(
        "PHMSET {key} a FIELDS 1 f 1 a/b FIELDS 2 f 2 g 3 a/b/c FIELDS 1 h 4 ab FIELDS 1 f 5"
    );
    run(connection, &line, OK);
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn fields_at_a_path_are_set_and_read() {
    on_connection(|connection| {
        run(connection, "PHSET ph:set a/b FIELDS 2 f 1 g 2", OK);
        run(connection, "PHSET ph:set a/b FIELDS 1 f 3", OK);
        let reply = b"*3\r\n$1\r\n3\r\n$-1\r\n$1\r\n2\r\n";
        run(connection, "PHGET ph:set a/b f none g", reply);
        run(connection, "PHGET ph:set a f", b"*1\r\n$-1\r\n");
        run(connection, "PHGET ph:set /a/b f", b"*1\r\n$-1\r\n");
        run(connection, "PHGET ph:none a f", b"*1\r\n$-1\r\n");
        run(connection, "TYPE ph:set", b"+pathhash\r\n");
        run(connection, "OBJECT ENCODING ph:set", &bulk(b"pathhash"));
    });
}

#[test]
fn setting_only_new_or_only_present_fields() {
    on_connection(|connection| {
        run(connection, "PHSET ph:only a FXX FIELDS 1 f 1", MISSING);
        run(connection, "PHSET ph:only a FNX FIELDS 1 f 1", OK);
        run(connection, "PHSET ph:only a FNX FIELDS 2 f 2 g 2", MISSING);
        run(connection, "PHGETALL ph:only a", &array(&["f", "1"]));
        run(connection, "PHSET ph:only a FXX FIELDS 1 f 3", OK);
        run(connection, "PHGETALL ph:only a", &array(&["f", "3"]));
    });
}

#[test]
fn several_paths_at_once() {
    on_connection(|connection| {
        fill(connection, "ph:several");
        run(
            connection,
            "PHMGET ph:several a FIELDS 1 f a/b FIELDS 2 g none no FIELDS 1 f",
            b"*4\r\n$1\r\n1\r\n$1\r\n3\r\n$-1\r\n$-1\r\n",
        );
        run(connection, "PHGETALL ph:several none", b"*0\r\n");
    });
}

#[test]
fn stored_prefixes_from_long_to_short() {
    on_connection(|connection| {
        fill(connection, "ph:prefixes");
        let all = array(&["a/b/c", "a/b", "a"]);
        run(connection, "PHPREFIXES ph:prefixes a/b/c/d", &all);
        run(connection, "PHPREFIXES ph:prefixes a/b/c", &all);
        for (line, prefixes) in [
            ("PHPREFIXES ph:prefixes abc", &["ab", "a"][..]),
            ("PHPREFIXES ph:prefixes a/b/c EXCLUDESELF", &["a/b", "a"]),
            ("PHPREFIXES ph:prefixes a/b/c COUNT 1", &["a/b/c"]),
            ("PHPREFIXES ph:prefixes a/b/c MAXPATHLEN 3", &["a/b", "a"]),
            ("PHPREFIXES ph:prefixes none", &[]),
            ("PHPREFIXES ph:none a", &[]),
        ] {
            run(connection, line, &array(prefixes));
        }
        run(
            connection,
            "PHPREFIXES ph:prefixes a/b/c LENGTHS",
            b"*3\r\n:5\r\n:3\r\n:1\r\n",
        );
    });
}

#[test]
fn prefixes_with_their_fields() {
    on_connection(|connection| {
        fill(connection, "ph:inherited");
        run(
            connection,
            "PHPREFIXES ph:inherited ab WITHVALUES",
            b"*2\r\n*2\r\n$2\r\nab\r\n*2\r\n$1\r\nf\r\n$1\r\n5\r\n\
              *2\r\n$1\r\na\r\n*2\r\n$1\r\nf\r\n$1\r\n1\r\n",
        );
        run(
            connection,
            "PHPREFIXES ph:inherited a/b FIELDS 2 f g",
            b"*2\r\n*2\r\n$3\r\na/b\r\n*2\r\n$1\r\n2\r\n$1\r\n3\r\n\
              *2\r\n$1\r\na\r\n*2\r\n$1\r\n1\r\n$-1\r\n",
        );
    });
}

#[test]
fn counting_paths() {
    on_connection(|connection| {
        fill(connection, "ph:count");
        run(connection, "PHPATHCOUNT ph:count", b":4\r\n");
        run(connection, "PHPATHCOUNT ph:count PREFIX a/", b":2\r\n");
        run(connection, "PHPATHCOUNT ph:none", b":0\r\n");
        run(connection, "PHPATHEXISTS ph:count a/b", b":1\r\n");
        run(connection, "PHPATHEXISTS ph:count a/", b":0\r\n");
    });
}

#[test]
fn deleting_fields_deletes_empty_paths_and_the_key() {
    on_connection(|connection| {
        run(connection, "PHSET ph:fields a FIELDS 2 f 1 g 2", OK);
        run(connection, "PHSET ph:fields b FIELDS 2 f 1 g 2", OK);
        run(connection, "PHDEL ph:fields a f none", b":1\r\n");
        run(connection, "PHDEL ph:fields a g", b":1\r\n");
        run(connection, "PHPATHEXISTS ph:fields a", b":0\r\n");
        run(connection, "PHDEL ph:fields b", b":1\r\n");
        run(connection, "EXISTS ph:fields", b":0\r\n");
    });
}

#[test]
fn deleting_paths() {
    on_connection(|connection| {
        fill(connection, "ph:paths");
        run(connection, "PHPATHDEL ph:paths a/b", b":1\r\n");
        run(connection, "PHPATHDEL ph:paths a/b", b":0\r\n");
        run(connection, "PHPATHEXISTS ph:paths a/b/c", b":1\r\n");
        run(connection, "PHPATHDEL ph:paths a WITHSUBPATHS", b":3\r\n");
        run(connection, "EXISTS ph:paths", b":0\r\n");
    });
}

#[test]
fn walking_through_paths_and_fields() {
    on_connection(|connection| {
        fill(connection, "ph:scan");
        let start = b"*2\r\n$1\r\n0\r\n";
        let paths = array(&["a", "a/b", "a/b/c", "ab"]);
        run(
            connection,
            "PHPATHSCAN ph:scan 0",
            &[start, &paths[..]].concat(),
        );
        let paths = array(&["a/b", "a/b/c"]);
        let line = "PHPATHSCAN ph:scan 0 PREFIX a/";
        run(connection, line, &[start, &paths[..]].concat());
        let fields = array(&["g", "3"]);
        let line = "PHSCAN ph:scan a/b 0 MATCH g*";
        run(connection, line, &[start, &fields[..]].concat());
        run(
            connection,
            "PHSCAN ph:scan none 0",
            b"*2\r\n$1\r\n0\r\n*0\r\n",
        );
        run(
            connection,
            "PHPATHSCAN ph:scan ab",
            b"-ERR invalid cursor\r\n",
        );
    });
}

#[test]
fn a_walk_goes_on_from_its_cursor() {
    on_connection(|connection| {
        fill(connection, "ph:cursor");
        connection.send(&request(&[
            b"PHPATHSCAN",
            b"ph:cursor",
            b"0",
            b"COUNT",
            b"2",
        ]));
        let end = array(&["a", "a/b"]);
        let mut reply = Vec::new();
        while !reply.ends_with(&end) {
            reply.extend(connection.receive_exactly(1));
        }
        let text = String::from_utf8(reply).unwrap();
        let cursor = text.split("\r\n").nth(2).unwrap();
        assert_ne!(cursor, "0");
        let rest = array(&["a/b/c", "ab"]);
        let line = format!("PHPATHSCAN ph:cursor {cursor} COUNT 10");
        run(
            connection,
            &line,
            &[b"*2\r\n$1\r\n0\r\n", &rest[..]].concat(),
        );
    });
}

#[test]
fn other_types_and_wrong_arguments() {
    on_connection(|connection| {
        run(connection, "SET ph:string 1", OK);
        run(connection, "PHSET ph:string a FIELDS 1 f v", WRONG_TYPE);
        run(connection, "HSET ph:hash f v", b":1\r\n");
        run(connection, "PHGETALL ph:hash a", WRONG_TYPE);
        run(connection, "PHSET ph:wrong a FIELDS 1 f v", OK);
        run(connection, "HGETALL ph:wrong", WRONG_TYPE);
        run(
            connection,
            "PHSET ph:wrong a FIELDS 2 f v",
            b"-ERR syntax error\r\n",
        );
        let reply = b"-ERR value is not an integer or out of range\r\n";
        run(connection, "PHSET ph:wrong a FIELDS x f v", reply);
    });
}

#[test]
fn resp3_shows_fields_as_maps() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "PHSET ph:resp3 a FIELDS 1 f v", OK);
        let map = b"%1\r\n$1\r\nf\r\n$1\r\nv\r\n";
        run(connection, "PHGETALL ph:resp3 a", map);
        let reply = [b"*1\r\n*2\r\n$1\r\na\r\n", &map[..]].concat();
        run(connection, "PHPREFIXES ph:resp3 a WITHVALUES", &reply);
        run(connection, "PHGET ph:resp3 a none", b"*1\r\n_\r\n");
    });
}
