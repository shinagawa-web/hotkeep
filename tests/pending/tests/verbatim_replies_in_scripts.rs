use support::{array, bulk, exchange, on_connection, request};

fn check(script: &str, in_version_2: &[u8], in_version_3: &[u8]) {
    println!("{script}");
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    on_connection(|connection| {
        exchange(connection, &eval, in_version_2);
        connection.send(&request(&[b"HELLO", b"3"]));
        connection.send(&request(&[b"ECHO", b"greeted"]));
        let mut greeting = Vec::new();
        while !greeting.ends_with(b"$7\r\ngreeted\r\n") {
            greeting.extend(connection.receive_exactly(1));
        }
        exchange(connection, &eval, in_version_3);
    });
}

fn check_both(script: &str, reply: &[u8]) {
    check(script, reply, reply);
}

#[test]
fn verbatim_replies_are_tables() {
    for call in ["'INFO', 'server'", "'LOLWUT'"] {
        let script = format!(
            "redis.setresp(3) local reply = redis.call({call}) \
             local text, names = reply.verbatim_string, 0 \
             for _ in pairs(reply) do names = names + 1 end \
             for _ in pairs(text) do names = names + 1 end \
             return {{names, text.format, type(text.string), #text.string > 8 and 1}}"
        );
        check_both(&script, b"*4\r\n:3\r\n$3\r\ntxt\r\n$6\r\nstring\r\n:1\r\n");
    }
    check_both(
        "redis.setresp(3) local reply = redis.call('INFO', 'server') \
         return {string.sub(reply.verbatim_string.string, 1, 10)}",
        &array(&["# Server\r\n"]),
    );
    check_both(
        "return string.sub(redis.call('INFO', 'server'), 1, 10)",
        &bulk(b"# Server\r\n"),
    );
}

#[test]
fn verbatim_replies_are_returned() {
    check(
        "redis.setresp(3) local reply = redis.call('INFO', 'server') \
         reply.verbatim_string.string = 'a\\r\\nb' return reply",
        b"$4\r\na\r\nb\r\n",
        b"=8\r\ntxt:a\r\nb\r\n",
    );
    check(
        "redis.setresp(3) return redis.call('INFO', 'nothing')",
        b"$0\r\n\r\n",
        b"=4\r\ntxt:\r\n",
    );
}

#[test]
fn tables_without_both_texts_are_lists() {
    check_both(
        "return {verbatim_string = {string = 5, format = 'txt'}}",
        b"*0\r\n",
    );
    check_both(
        "return {verbatim_string = {string = 'a'}, 7}",
        b"*1\r\n:7\r\n",
    );
    check_both(
        "return {verbatim_string = {format = 'txt'}, 7}",
        b"*1\r\n:7\r\n",
    );
}
