use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use crate::measures::hold;
use crate::{Key, commands};

/// The names in capitals that no longer mean the command of this name, each with the command that
/// it means now.
type Names = BTreeMap<Vec<u8>, Option<Key>>;

static GIVEN: Mutex<Names> = Mutex::new(Names::new());
static NAMES: OnceLock<Names> = OnceLock::new();

fn find(names: &Names, name: &[u8]) -> Option<Key> {
    let known = || commands::find(name).map(|_| name.into());
    names.get(name).cloned().unwrap_or_else(known)
}

/// Gives a command another name, or none if the new one is empty.
pub fn rename(from: &str, to: &str) -> Option<()> {
    let [from, to] = [from, to].map(|name| name.to_ascii_uppercase().into_bytes());
    let mut names = hold(&GIVEN);
    let command = find(&names, &from)?;
    names.insert(from, None);
    if !to.is_empty() {
        find(&names, &to).is_none().then_some(())?;
        names.insert(to, Some(command));
    }
    Some(())
}

pub fn start() {
    let names = hold(&GIVEN).clone();
    if !names.is_empty() {
        let _ = NAMES.set(names);
    }
}

/// Puts the first name of the command in place of its new one. A name that means no command any
/// more gets a zero byte at its end: it is then unknown, and errors show it without that byte.
#[inline(always)]
pub fn restore(request: &mut [Key]) {
    if let Some(names) = NAMES.get() {
        restore_with(names, request);
    }
}

#[cold]
fn restore_with(names: &Names, request: &mut [Key]) {
    let first = request.first_mut();
    let found = first.map(|name| (names.get(&name.to_ascii_uppercase()), name));
    if let Some((Some(command), name)) = found {
        let gone = || [&**name, b"\0"].concat().into();
        *name = command.clone().unwrap_or_else(gone);
    }
}
