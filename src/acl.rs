use std::fs::File;
use std::io::Read;

use crate::clients::{self, Client};
use crate::users::{self, CATEGORIES, Selector, User, has_category};
use crate::{
    ERROR_LIMIT, Key, NOT_A_NUMBER, bulk, bulks, channels, commands, descriptions, missing,
    parse_number, set_kind, shorten, write_integer,
};

const MOST_BITS: i64 = 4096;
const DEFAULT_BITS: i64 = 256;
const OF_SELECTOR: i64 = 4;
const OF_USER: i64 = 4;
const KEPT_USER: &str = "-ERR The 'default' user cannot be removed\r\n";
const WRONG_BITS: &str = "-ERR ACL GENPASS argument must be the number of bits for the output \
    password, a positive number up to 4096\r\n";

type Reply = Result<(), Vec<u8>>;

fn start_map(fields: i64, protocol: i64, replies: &mut Vec<u8>) {
    if protocol == 3 {
        write_integer(b'%', fields, replies);
    } else {
        write_integer(b'*', fields * 2, replies);
    }
}

fn show_selector(selector: &Selector, replies: &mut Vec<u8>) -> Option<()> {
    let fields = [
        ("commands", selector.show_commands().into()),
        ("keys", selector.show_keys()),
        ("channels", selector.show_channels()),
        ("databases", b"alldbs".to_vec()),
    ];
    for (name, value) in &fields {
        bulk(name.as_bytes(), replies)?;
        bulk(value, replies)?;
    }
    Some(())
}

fn show_user(user: &User, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    start_map(OF_USER + OF_SELECTOR, protocol, replies);
    let flags = user.list_flags();
    bulk(b"flags", replies)?;
    bulks(set_kind(protocol), flags.len(), flags.iter(), replies)?;
    let hashes = &user.passwords;
    bulk(b"passwords", replies)?;
    bulks('*', hashes.len(), hashes.iter(), replies)?;
    show_selector(&user.selectors[0], replies)?;
    let others = &user.selectors[1..];
    bulk(b"selectors", replies)?;
    write_integer(b'*', others.len() as i64, replies);
    for selector in others {
        start_map(OF_SELECTOR, protocol, replies);
        show_selector(selector, replies)?;
    }
    bulk(b"roles", replies)?;
    replies.extend(b"*0\r\n");
    Some(())
}

fn set_user(words: &[Key], client: &mut Client) -> Reply {
    let (before, user) = users::change(&words[0], &words[1..])?;
    if before.is_some() {
        let lost =
            channels::find_listeners(|name, is_pattern| !user.allows_channel(name, is_pattern));
        clients::end_of_user(&user.name, |id| lost.contains(&id), client);
    }
    Ok(())
}

fn remove_users(names: &[Key], client: &mut Client) -> Result<i64, Vec<u8>> {
    if names.iter().any(|name| **name == *b"default") {
        return Err(KEPT_USER.into());
    }
    let mut count = 0;
    for name in names.iter().filter(|name| users::remove(name)) {
        clients::end_of_user(name, |_| true, client);
        count += 1;
    }
    Ok(count)
}

fn list_commands(category: &[u8], replies: &mut Vec<u8>) -> Result<Option<()>, Vec<u8>> {
    let wanted = String::from_utf8_lossy(category).to_ascii_lowercase();
    if !CATEGORIES.contains(&&*wanted) {
        let shown = shorten(category, ERROR_LIMIT);
        return Err([b"-ERR Unknown category '", &*shown, b"'\r\n"].concat());
    }
    let names = descriptions::list_names();
    let names = names.filter(|(_, [_, categories, _])| has_category(categories, &wanted));
    let names: Vec<_> = names.map(|(name, _)| name).collect();
    Ok(bulks('*', names.len(), names.iter(), replies))
}

fn make_password(bits: Option<&Key>) -> Result<String, Vec<u8>> {
    let bits = match bits {
        Some(bits) => parse_number(bits, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?,
        None => DEFAULT_BITS,
    };
    let is_allowed = (1..=MOST_BITS).contains(&bits);
    is_allowed.then_some(()).ok_or(WRONG_BITS)?;
    let digits = (bits as usize).div_ceil(4);
    let mut bytes = vec![0; digits.div_ceil(2)];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| format!("-ERR no random bytes: {error}\r\n"))?;
    let mut text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    text.truncate(digits);
    Ok(text)
}

fn try_command(name: &[u8], request: &[Key]) -> Result<Option<Vec<u8>>, Vec<u8>> {
    let user = users::find(name).ok_or_else(|| {
        let shown = shorten(name, ERROR_LIMIT);
        [b"-ERR User '", &*shown, b"' not found\r\n"].concat()
    })?;
    if !commands::is_known(request) {
        let shown = shorten(&request[0], ERROR_LIMIT);
        return Err([b"-ERR Command '", &*shown, b"' not found\r\n"].concat());
    }
    let upper = request[0].to_ascii_uppercase();
    commands::find_mistake(&upper, request).map_or(Ok(()), Err)?;
    Ok(user
        .check(request)
        .err()
        .map(|denied| user.explain(&denied)))
}

fn answer(
    request: &[Key],
    client: &mut Client,
    replies: &mut Vec<u8>,
) -> Result<Option<()>, Vec<u8>> {
    let protocol = client.protocol;
    Ok(match (&*request[1].to_ascii_uppercase(), &request[2..]) {
        (b"SETUSER", words) => {
            set_user(words, client)?;
            replies.extend(b"+OK\r\n");
            Some(())
        }
        (b"DELUSER", names) => {
            write_integer(b':', remove_users(names, client)?, replies);
            Some(())
        }
        (b"GETUSER", [name]) => match users::find(name) {
            Some(user) => show_user(&user, protocol, replies),
            None => {
                missing(protocol, replies);
                Some(())
            }
        },
        (b"USERS", _) => {
            let users = users::list();
            let names = users.iter().map(|user| &user.name);
            bulks('*', users.len(), names, replies)
        }
        (b"LIST", _) => {
            let users = users::list().into_iter();
            let lines = users.map(|user| [b"user ", &*user.name, b" ", &*user.describe()].concat());
            let lines: Vec<_> = lines.collect();
            bulks('*', lines.len(), lines.iter(), replies)
        }
        (b"CAT", [category]) => list_commands(category, replies)?,
        (b"CAT", _) => bulks('*', CATEGORIES.len(), CATEGORIES.iter(), replies),
        (b"GENPASS", words) => bulk(make_password(words.first())?.as_bytes(), replies),
        (b"DRYRUN", [name, request @ ..]) => match try_command(name, request)? {
            Some(reason) => bulk(&reason, replies),
            None => {
                replies.extend(b"+OK\r\n");
                Some(())
            }
        },
        _ => bulk(&client.user.name, replies),
    })
}

pub fn run(request: &[Key], client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
    let checked = commands::find_mistake(b"ACL", request).map_or(Ok(()), Err);
    match checked.and_then(|()| answer(request, client, replies)) {
        Ok(done) => {
            let end = client.listed.is_killed().then_some(replies.len());
            client.last_reply = client.last_reply.or(end);
            done
        }
        Err(error) => {
            replies.extend(error);
            Some(())
        }
    }
}
