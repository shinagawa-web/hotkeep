use support::{Connection, OK, array, bulk, exchange, on_connection, request, run};

const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const EMPTIED: &[u8] = b"\x15\x00\x00\x01\x01\x00\x00\x01\x01\x01\x00\
    \x51\x00\x78\xa3\xcf\xe6\x7a\x70\x13\xe0";
const ONE_ENTRY: &[u8] = b"\x15\x01\x10\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\
    \x00\x01\x1d\x1d\x00\x00\x00\x0a\x00\x01\x01\x00\x01\x01\x01\x81\x66\x02\x00\x01\x02\x01\
    \x00\x01\x00\x01\x81\x76\x02\x04\x01\xff\x01\x01\x01\x01\x01\x00\x00\x01\x00\x51\x00\x2a\
    \x70\x65\x43\x36\x56\xeb\x87";
const WITH_GROUPS: &[u8] = b"\
    \x15\x01\x10\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x01\x40\x54\
    \x54\x00\x00\x00\x22\x00\x03\x01\x02\x01\x01\x01\x81\x66\x02\x00\x01\x03\x01\x00\x01\
    \x00\x01\x81\x76\x02\x04\x01\x02\x01\x00\x01\x04\x01\x81\x77\x02\x04\x01\x03\x01\x01\
    \x01\x00\x01\x81\x78\x02\x04\x01\x00\x01\x01\x01\x01\x01\x02\x01\x81\x67\x02\xc1\x2c\
    \x02\x81\x68\x02\xdf\xf9\x02\x08\x01\x02\x01\x02\x01\x00\x01\x81\x79\x02\x04\x01\xff\
    \x03\x03\x01\x01\x05\x02\x01\x05\x02\x01\x67\x02\x02\x81\xff\xff\xff\xff\xff\xff\xff\
    \xff\x01\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x02\x4c\x0f\xa7\
    \xd3\xa2\x01\x00\x00\x01\x02\x01\x63\x4c\x0f\xa7\xd3\xa2\x01\x00\x00\x4c\x0f\xa7\xd3\
    \xa2\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x02\
    \x01\x64\x4d\x0f\xa7\xd3\xa2\x01\x00\x00\xff\xff\xff\xff\xff\xff\xff\xff\x00\x01\x68\
    \x03\x01\x81\xff\xff\xff\xff\xff\xff\xff\xff\x00\x00\x51\x00\x17\xc5\x3d\x97\xf5\xed\
    \xf9\xa0";
const ALL_OF_GROUPS: &str = "\
    *18 $6 length :3 $15 radix-tree-keys :1 $16 radix-tree-nodes :2 $17 last-generated-id \
    $3 3-1 $20 max-deleted-entry-id $3 2-1 $13 entries-added :5 $23 recorded-first-entry-id \
    $3 1-5 $7 entries *3 *2 $3 1-5 *2 $1 f $1 w *2 $3 2-2 *4 $1 g $3 300 $1 h $2 -7 *2 $3 \
    3-1 *2 $1 f $1 y $6 groups *2 *14 $4 name $1 g $17 last-delivered-id $3 2-2 $12 \
    entries-read $-1 $3 lag $-1 $9 pel-count :1 $7 pending *1 *4 $3 2-2 $1 c :1798847270732 \
    :1 $9 consumers *2 *10 $4 name $1 c $9 seen-time :1798847270732 $11 active-time \
    :1798847270732 $9 pel-count :1 $7 pending *1 *3 $3 2-2 :1798847270732 :1 *10 $4 name $1 \
    d $9 seen-time :1798847270733 $11 active-time :-1 $9 pel-count :0 $7 pending *0 *14 $4 \
    name $1 h $17 last-delivered-id $3 3-1 $12 entries-read $-1 $3 lag :0 $9 pel-count :0 \
    $7 pending *0 $9 consumers *0";
const STREAM: u8 = 21;
const FAR: i64 = 4000000000000;
const NONE: i64 = -1;
const UNKNOWN: &[u8] = b"\x81\xff\xff\xff\xff\xff\xff\xff\xff";
const POLYNOMIAL: u64 = 0xad93d23594c935a9;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn restore(connection: &mut Connection, key: &str, dumped: &[u8], reply: &[u8]) {
    let words = [b"RESTORE", key.as_bytes(), b"0", dumped, b"REPLACE"];
    exchange(connection, &request(&words), reply);
}

fn restore_value(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    let content = [value, b"\x51\x00"].concat();
    let sum = checksum(&content).to_le_bytes();
    restore(connection, key, &[&content[..], &sum].concat(), reply);
}

fn expect_bad(connection: &mut Connection, key: &str, values: &[Vec<u8>]) {
    for (place, value) in values.iter().enumerate() {
        let key = format!("{key}:{place}");
        restore_value(connection, &key, value, BAD_DATA);
        run(connection, &format!("EXISTS {key}"), b":0\r\n");
    }
}

fn lines(text: &str) -> Vec<u8> {
    let lines = text.split(' ').map(|line| format!("{line}\r\n"));
    lines.collect::<String>().into_bytes()
}

fn id(time: u64, sequence: u64) -> Vec<u8> {
    [time.to_be_bytes(), sequence.to_be_bytes()].concat()
}

fn text(bytes: &[u8]) -> Vec<u8> {
    [&[0x80][..], &(bytes.len() as u32).to_be_bytes(), bytes].concat()
}

fn part(part: &str) -> Vec<u8> {
    let entry = match part.parse::<i16>() {
        Ok(number) => [&[0xf1][..], &number.to_le_bytes()].concat(),
        Err(_) => [&[0x80 | part.len() as u8], part.as_bytes()].concat(),
    };
    [&entry[..], &[entry.len() as u8]].concat()
}

fn node(first: Vec<u8>, parts: &str) -> Vec<u8> {
    let parts: Vec<_> = parts.split_whitespace().map(part).collect();
    let entries = parts.concat();
    let total = (entries.len() as u32 + 7).to_le_bytes();
    let count = (parts.len() as u16).to_le_bytes();
    let listpack = [&total[..], &count, &entries, b"\xff"].concat();
    [text(&first), text(&listpack)].concat()
}

fn stream(nodes: &[Vec<u8>], rest: &[u8], groups: &[Vec<u8>]) -> Vec<u8> {
    let start = [STREAM, nodes.len() as u8];
    let count = [groups.len() as u8];
    [&start, &nodes.concat()[..], rest, &count, &groups.concat()].concat()
}

fn one_node(parts: &str) -> Vec<u8> {
    stream(
        &[node(id(1, 1), parts)],
        b"\x01\x01\x01\x01\x01\x00\x00\x01",
        &[],
    )
}

fn pending(ids: &[(u64, u64)]) -> Vec<u8> {
    let entries = ids.iter().map(|(time, sequence)| {
        let delivered = [&FAR.to_le_bytes()[..], b"\x03"].concat();
        [id(*time, *sequence), delivered].concat()
    });
    let entries: Vec<_> = entries.collect();
    [&[ids.len() as u8][..], &entries.concat()].concat()
}

fn consumer(name: &str, active: i64, ids: &[(u64, u64)]) -> Vec<u8> {
    let times = [FAR.to_le_bytes(), active.to_le_bytes()].concat();
    let ids: Vec<_> = ids
        .iter()
        .map(|(time, sequence)| id(*time, *sequence))
        .collect();
    let start = [&[name.len() as u8], name.as_bytes(), &times].concat();
    [&start, &[ids.len() as u8][..], &ids.concat()].concat()
}

fn group(read: &[u8], pending: Vec<u8>, consumers: &[Vec<u8>]) -> Vec<u8> {
    let start = [b"\x05group\x01\x01", read].concat();
    let count = [consumers.len() as u8];
    [&start, &pending, &count[..], &consumers.concat()].concat()
}

fn with_groups(groups: &[Vec<u8>]) -> Vec<u8> {
    let nodes = [node(id(1, 1), "2 0 1 f 0 2 0 0 v 4 2 1 0 w 4")];
    stream(&nodes, b"\x02\x02\x01\x01\x01\x00\x00\x02", groups)
}

#[test]
fn a_stream_of_valkey_is_restored() {
    on_connection(|connection| {
        restore(connection, "logs:one", ONE_ENTRY, OK);
        run(connection, "TYPE logs:one", b"+stream\r\n");
        let entries = lines("*1 *2 $3 1-1 *2 $1 f $1 v");
        run(connection, "XRANGE logs:one - +", &entries);
        run(
            connection,
            "XADD logs:one 1-1 f v",
            b"-ERR The ID specified in XADD is equal or \
            smaller than the target stream top item\r\n",
        );
        run(connection, "XADD logs:one 1-* f w", &bulk(b"1-2"));
        run(connection, "XLEN logs:one", b":2\r\n");
    });
}

#[test]
fn a_stream_without_entries_is_restored() {
    on_connection(|connection| {
        restore(connection, "logs:emptied", EMPTIED, OK);
        run(connection, "XLEN logs:emptied", b":0\r\n");
        run(connection, "XRANGE logs:emptied - +", &array(&[""; 0]));
        run(
            connection,
            "XINFO STREAM logs:emptied FULL",
            &lines(
                "*18 $6 length :0 $15 radix-tree-keys :0 $16 radix-tree-nodes :1 \
                 $17 last-generated-id $3 1-1 $20 max-deleted-entry-id $3 1-1 \
                 $13 entries-added :1 $23 recorded-first-entry-id $3 0-0 $7 entries *0 \
                 $6 groups *0",
            ),
        );
        run(connection, "XADD logs:emptied 1-* f v", &bulk(b"1-2"));
    });
}

#[test]
fn a_trimmed_stream_with_groups_is_restored() {
    on_connection(|connection| {
        restore(connection, "logs:groups", WITH_GROUPS, OK);
        run(
            connection,
            "XINFO STREAM logs:groups FULL",
            &lines(ALL_OF_GROUPS),
        );
        let waiting = lines("*4 :1 $3 2-2 $3 2-2 *1 *2 $1 c $1 1");
        run(connection, "XPENDING logs:groups g", &waiting);
        run(
            connection,
            "XREADGROUP GROUP g d STREAMS logs:groups >",
            &lines("*1 *2 $11 logs:groups *1 *2 $3 3-1 *2 $1 f $1 y"),
        );
        run(
            connection,
            "XREADGROUP GROUP g c STREAMS logs:groups 0",
            &lines("*1 *2 $11 logs:groups *1 *2 $3 2-2 *4 $1 g $3 300 $1 h $2 -7"),
        );
        run(
            connection,
            "XREADGROUP GROUP h c STREAMS logs:groups >",
            b"*-1\r\n",
        );
        let claimed = lines("*1 $3 2-2");
        run(connection, "XCLAIM logs:groups g d 0 2-2 JUSTID", &claimed);
        run(connection, "XACK logs:groups g 2-2 3-1 1-5", b":2\r\n");
        run(
            connection,
            "XPENDING logs:groups g",
            &lines("*4 :0 $-1 $-1 *-1"),
        );
    });
}

#[test]
fn a_stream_of_several_nodes_is_restored() {
    on_connection(|connection| {
        let nodes = [
            node(id(1, 5), "2 1 1 f 0 2 0 0 v 4 3 0 1 w 4 0 1 -4 2 a b c d 8"),
            node(id(2, 2), "0 1 2 f g 0 3 0 0 x y 5"),
            node(id(3, 0), "1 0 0 0 0 0 0 1 300 -2 6"),
        ];
        let value = stream(&nodes, b"\x03\x04\x00\x01\x05\x02\x02\x09", &[]);
        restore_value(connection, "logs:nodes", &value, OK);
        run(
            connection,
            "XRANGE logs:nodes - +",
            &lines(
                "*3 *2 $3 1-5 *2 $1 f $1 v *2 $3 2-1 *4 $1 a $1 b $1 c $1 d \
                 *2 $3 3-0 *2 $3 300 $2 -2",
            ),
        );
        run(connection, "XDEL logs:nodes 1-6 2-1 2-2", b":1\r\n");
        run(connection, "XADD logs:nodes 4-* f v", &bulk(b"4-1"));
        run(connection, "XLEN logs:nodes", b":3\r\n");
    });
}

#[test]
fn pending_entries_keep_their_consumer_and_count() {
    on_connection(|connection| {
        let consumers = [
            consumer("a", NONE, &[(2, 1)]),
            consumer("b", NONE, &[(1, 1)]),
        ];
        let groups = [group(b"\x01", pending(&[(1, 1), (2, 1)]), &consumers)];
        restore_value(connection, "logs:pending", &with_groups(&groups), OK);
        run(
            connection,
            "XPENDING logs:pending group - + 9",
            &lines("*2 *4 $3 1-1 $1 b :0 :3 *4 $3 2-1 $1 a :0 :3"),
        );
        run(
            connection,
            "XINFO CONSUMERS logs:pending group",
            &lines(
                "*2 *8 $4 name $1 a $7 pending :1 $4 idle :0 $8 inactive :-1 \
                 *8 $4 name $1 b $7 pending :1 $4 idle :0 $8 inactive :-1",
            ),
        );
        run(
            connection,
            "XINFO GROUPS logs:pending",
            &lines(
                "*1 *12 $4 name $5 group $9 consumers :2 $7 pending :2 \
                 $17 last-delivered-id $3 1-1 $12 entries-read :1 $3 lag :1",
            ),
        );
        run(connection, "XACK logs:pending group 1-1", b":1\r\n");
        let waiting = lines("*4 :1 $3 2-1 $3 2-1 *1 *2 $1 a $1 1");
        run(connection, "XPENDING logs:pending group", &waiting);
    });
}

#[test]
fn groups_that_are_wrong_are_refused() {
    on_connection(|connection| {
        restore_value(connection, "logs:grouped", &with_groups(&[]), OK);
        let one = pending(&[(1, 1)]);
        let owner = consumer("a", NONE, &[(1, 1)]);
        let empty = group(UNKNOWN, pending(&[]), &[]);
        let wrong = [
            vec![group(UNKNOWN, one.clone(), &[])],
            vec![group(UNKNOWN, pending(&[]), std::slice::from_ref(&owner))],
            vec![group(
                UNKNOWN,
                one.clone(),
                &[owner, consumer("b", NONE, &[(1, 1)])],
            )],
            vec![group(
                UNKNOWN,
                one.clone(),
                &[consumer("a", NONE, &[(1, 1), (1, 1)])],
            )],
            vec![group(UNKNOWN, one, &[consumer("a", NONE, &[(2, 1)])])],
            vec![group(UNKNOWN, pending(&[(1, 1), (1, 1)]), &[])],
            vec![group(
                UNKNOWN,
                pending(&[]),
                &[consumer("a", NONE, &[]), consumer("a", NONE, &[])],
            )],
            vec![empty.clone(), empty],
        ];
        let wrong: Vec<_> = wrong.iter().map(|groups| with_groups(groups)).collect();
        expect_bad(connection, "logs:wrong", &wrong);
    });
}

#[test]
fn nodes_that_are_wrong_are_refused() {
    on_connection(|connection| {
        restore_value(
            connection,
            "logs:right",
            &one_node("1 0 1 f 0 2 0 0 v 4"),
            OK,
        );
        let wrong = [
            "",
            "1 0 1 f",
            "1 0 2 f 0 2 0 0 v 4",
            "1 0 -1 f 0 2 0 0 v 4",
            "1 0 1 f 1 2 0 0 v 4",
            "x 0 1 f 0 2 0 0 v 4",
            "-1 2 1 f 0 2 0 0 v 4",
            "1 x 1 f 0 2 0 0 v 4",
            "2 0 1 f 0 2 0 0 v 4",
            "0 1 1 f 0 2 0 0 v 4",
            "1 0 1 f 0 3 0 0 v 4",
            "1 1 1 f 0 2 0 0 v 4",
            "1 0 1 f 0 2 0 0 v 4 2 0 1 v 4",
            "1 0 1 f 0 2 0 0 v 5",
            "1 0 1 f 0 2 0 0 v",
            "1 0 1 f 0 2 x 0 v 4",
            "1 0 1 f 0 2 0 x v 4",
            "1 0 1 f 0 0 0 0 2 a b 6",
            "1 0 1 f 0 0 0 0 1 a b 5",
            "1 0 1 f 0 0 0 0 x a b 6",
        ];
        let wrong = wrong.map(one_node);
        expect_bad(connection, "logs:nodes:wrong", &wrong);
    });
}

#[test]
fn streams_with_wrong_lengths_are_refused() {
    on_connection(|connection| {
        restore(connection, "logs:whole", ONE_ENTRY, OK);
        let entry = "1 0 1 f 0 2 0 0 v 4";
        let (right, rest) = (node(id(1, 1), entry), b"\x01\x01\x01\x01\x01\x00\x00\x01");
        let mut wrong = vec![
            stream(&[node(id(1, 1)[1..].into(), entry)], rest, &[]),
            stream(&[node([id(1, 1), vec![0]].concat(), entry)], rest, &[]),
            stream(
                std::slice::from_ref(&right),
                b"\x02\x01\x01\x01\x01\x00\x00\x01",
                &[],
            ),
            stream(&[], rest, &[]),
            stream(
                &[right.clone(), right],
                b"\x02\x01\x01\x01\x01\x00\x00\x02",
                &[],
            ),
            [&[STREAM][..], UNKNOWN, &ONE_ENTRY[2..]].concat(),
        ];
        let value = &ONE_ENTRY[..ONE_ENTRY.len() - 10];
        // Valkey takes the version and the checksum for the last bytes of a value that is cut.
        wrong.extend((1..value.len() - 10).map(|length| value[..length].to_vec()));
        expect_bad(connection, "logs:lengths", &wrong);
    });
}
