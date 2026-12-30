use std::sync::{Barrier, LazyLock};
use std::thread;

use support::{Connection, OwnServer, bulk, request, start_cluster};

const CLIENTS: usize = 8;
const ROUNDS: usize = 40;

static CLUSTER: LazyLock<Vec<OwnServer>> = LazyLock::new(|| start_cluster(1));

fn connect() -> Connection {
    CLUSTER[0].connect("client: ")
}

fn expect(connection: &mut Connection, words: &[&str], reply: &[u8]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let received = connection.receive_exactly(reply.len());
    assert_eq!(received, reply, "{words:?}");
}

fn run_together(name: &str, find_text: impl Fn(usize) -> String + Sync) {
    let barrier = Barrier::new(CLIENTS);
    thread::scope(|scope| {
        for client in 0..CLIENTS {
            let (barrier, find_text) = (&barrier, &find_text);
            scope.spawn(move || {
                let mut connection = connect();
                let key = format!("{name}:{client}");
                for round in 0..ROUNDS {
                    let (text, value) = (find_text(round), format!("{client}:{round}"));
                    barrier.wait();
                    let words = [name, &text, "1", &key, &value];
                    expect(&mut connection, &words, &bulk(value.as_bytes()));
                }
            });
        }
    });
}

fn write_script(name: &str, round: usize) -> String {
    format!(
        "redis.call('SET', KEYS[1], ARGV[1]) \
         return redis.call('GET', KEYS[1]) -- {name} {round}"
    )
}

#[test]
fn new_scripts_run_at_the_same_time_on_keys_in_many_slots() {
    run_together("EVAL", |round| write_script("new", round));
}

#[test]
fn loaded_scripts_run_at_the_same_time_on_keys_in_many_slots() {
    let mut connection = connect();
    let hashes: Vec<_> = (0..ROUNDS)
        .map(|round| {
            let text = write_script("loaded", round);
            connection.send(&request(&[b"SCRIPT", b"LOAD", text.as_bytes()]));
            let reply = connection.receive_exactly(47);
            String::from_utf8(reply[5..45].to_vec()).unwrap()
        })
        .collect();
    run_together("EVALSHA", |round| hashes[round].clone());
}

#[test]
fn new_functions_run_at_the_same_time_on_keys_in_many_slots() {
    let mut connection = connect();
    for round in 0..ROUNDS {
        let text = format!(
            "#!lua name=library{round}\n\
             redis.register_function('function{round}', function(keys, values) \
             redis.call('SET', keys[1], values[1]) \
             return redis.call('GET', keys[1]) end)"
        );
        let reply = bulk(format!("library{round}").as_bytes());
        expect(&mut connection, &["FUNCTION", "LOAD", &text], &reply);
    }
    run_together("FCALL", |round| format!("function{round}"));
}
