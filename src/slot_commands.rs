use crate::cluster::{NOT_A_SLOT, read_slot};
use crate::{Key, Locks, Outcome, SYNTAX_ERROR, keys};

fn refuse(word: &Key) -> String {
    let word = String::from_utf8_lossy(word);
    let start = "-ERR unknown subcommand or wrong number of arguments for";
    format!("{start} '{word}'. Try CLUSTER HELP.\r\n")
}

fn read(text: &[u8]) -> Outcome<usize> {
    read_slot(text, NOT_A_SLOT).or(Err(NOT_A_SLOT))
}

fn read_flush(word: &Key, words: &[Key]) -> Result<usize, String> {
    (words.len() < 3).then_some(()).ok_or(refuse(word))?;
    let slot = read(&words[0])?;
    let has_mode = words[1..].iter().all(keys::is_mode);
    Ok(has_mode.then_some(slot).ok_or(SYNTAX_ERROR)?)
}

pub fn flush(word: &Key, words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    match read_flush(word, words) {
        Ok(slot) => {
            keys::remove_slot(slot, held)?;
            replies.extend(b"+OK\r\n");
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
