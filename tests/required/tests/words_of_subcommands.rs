use support::{exchange, on_connection, request};

const BAD_COUNT: &str = "-ERR count should be greater than or equal to -1\r\n";
const NO_TYPE: &str =
    "-ERR type should be one of the following: slow, large-request, large-reply\r\n";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

#[test]
fn commandlog_reads_the_count_before_the_type() {
    check(&["COMMANDLOG", "GET", "a", "b"], BAD_COUNT);
    check(&["COMMANDLOG", "GET", "-2", "b"], BAD_COUNT);
    check(&["COMMANDLOG", "GET", "1", "b"], NO_TYPE);
    check(&["COMMANDLOG", "LEN", "b"], NO_TYPE);
}

#[test]
fn slowlog_get_with_too_many_words_has_a_text_of_its_own() {
    for name in ["GET", "get", "gEt"] {
        let error = format!(
            "-ERR unknown subcommand or wrong number of arguments for '{name}'. \
             Try SLOWLOG HELP.\r\n"
        );
        check(&["SLOWLOG", name, "1", "2"], &error);
        check(&["SLOWLOG", name, "a", "b", "c"], &error);
    }
}

#[test]
fn empty_subcommands_are_unknown() {
    for name in ["COMMANDLOG", "LATENCY", "MODULE", "SLOWLOG"] {
        let error = format!("-ERR unknown subcommand ''. Try {name} HELP.\r\n");
        check(&[name, ""], &error);
        check(&[name, "", "slow"], &error);
    }
}

#[test]
fn script_flush_refuses_more_than_one_mode() {
    let error = "-ERR SCRIPT FLUSH only support SYNC|ASYNC option\r\n";
    check(&["SCRIPT", "FLUSH", "a"], error);
    check(&["SCRIPT", "FLUSH", "SYNC", "ASYNC"], error);
    check(&["SCRIPT", "FLUSH", "a", "b", "c"], error);
    check(&["SCRIPT", "FLUSH", "async"], "+OK\r\n");
}
