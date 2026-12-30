use support::{array, bulk, exchange, key, on_connection, request};

const SIZES: [usize; 4] = [5, 64, 100, 128];
const SCORES: [&str; 6] = ["-1", "0", "2.5", "3.14159", "40", "1000"];

fn order(members: &[(f64, Vec<u8>)]) -> Vec<Vec<u8>> {
    let mut members = members.to_vec();
    members.sort_by(|one, other| one.partial_cmp(other).unwrap());
    members.into_iter().map(|(_, name)| name).collect()
}

#[test]
fn members_move_up_and_down_and_stay() {
    on_connection(|connection| {
        for size in SIZES {
            let set = key("set", size);
            let mut members = Vec::new();
            for number in 0..size {
                let (name, score) = (key("member", number), number.to_string());
                let words = [b"ZADD", &set[..], score.as_bytes(), &name];
                exchange(connection, &request(&words), b":1\r\n");
                members.push((number as f64, name));
            }
            for step in 0..size * 2 {
                let number = step * 7 % size;
                let score = SCORES[step % SCORES.len()];
                let name = members[number].1.clone();
                members[number].0 = score.parse().unwrap();
                let words = [b"ZADD", &set[..], score.as_bytes(), &name];
                exchange(connection, &request(&words), b":0\r\n");
                let words = [b"ZSCORE", &set[..], &name];
                exchange(connection, &request(&words), &bulk(score.as_bytes()));
                let words = [&b"ZRANGE"[..], &set, b"0", b"-1"];
                exchange(connection, &request(&words), &array(&order(&members)));
            }
        }
    });
}

#[test]
fn a_member_moves_by_one_place() {
    on_connection(|connection| {
        for size in SIZES {
            let set = key("near", size);
            for number in 0..size {
                let (name, score) = (key("member", number), (number * 10).to_string());
                let words = [b"ZADD", &set[..], score.as_bytes(), &name];
                exchange(connection, &request(&words), b":1\r\n");
            }
            let name = key("member", 2);
            for (added, score, rank) in [
                ("5", "25", b":2\r\n"),
                ("10", "35", b":3\r\n"),
                ("-1", "34", b":3\r\n"),
                ("-10", "24", b":2\r\n"),
                ("-24", "0", b":1\r\n"),
                ("-1", "-1", b":0\r\n"),
                ("-1", "-2", b":0\r\n"),
            ] {
                let words = [b"ZINCRBY", &set[..], added.as_bytes(), &name];
                exchange(connection, &request(&words), &bulk(score.as_bytes()));
                exchange(connection, &request(&[b"ZRANK", &set, &name]), rank);
            }
        }
    });
}
