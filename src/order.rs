use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use mlua::{Function, Lua, LuaOptions, StdLib};

use crate::measures::hold;

pub const SETTING: &str = "locale-collate";
const BY_BYTES: [&str; 5] = ["", "C", "POSIX", "C.UTF-8", "C.utf8"];
const NO_LOCALE: &str = "Invalid locale name";
const CHOOSE: &str = "return os.setlocale(..., 'collate') ~= nil";
const COMPARE: &str = "local all = ...
    return function(a, b)
        return all[a] < all[b] and -1 or all[b] < all[a] and 1 or 0
    end";

static NAME: Mutex<String> = Mutex::new(String::new());
static IS_BY_BYTES: AtomicBool = AtomicBool::new(true);

pub fn show() -> String {
    hold(&NAME).clone()
}

pub fn is_by_bytes() -> bool {
    IS_BY_BYTES.load(Relaxed)
}

pub fn choose(name: &[u8]) -> Result<(), &'static str> {
    let name = str::from_utf8(name).or(Err(NO_LOCALE))?;
    let is_by_bytes = BY_BYTES.contains(&name);
    let used = [name, "C"][usize::from(is_by_bytes)];
    let lua = Lua::new_with(StdLib::OS, LuaOptions::new()).or(Err(NO_LOCALE))?;
    let mut shown = hold(&NAME);
    let is_known = lua.load(CHOOSE).call(used).unwrap_or(false);
    is_known.then_some(()).ok_or(NO_LOCALE)?;
    *shown = name.into();
    IS_BY_BYTES.store(is_by_bytes, Relaxed);
    Ok(())
}

pub fn sort(texts: &[Option<&[u8]>]) -> mlua::Result<Vec<usize>> {
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::new())?;
    let all = lua.create_table()?;
    for (place, text) in texts.iter().enumerate() {
        all.raw_set(place, lua.create_string(text.unwrap_or_default())?)?;
    }
    let compare: Function = lua.load(COMPARE).call(all)?;
    let mut places: Vec<_> = (0..texts.len()).collect();
    places.sort_by(|one, other| {
        let is_there = texts[*one].is_some().cmp(&texts[*other].is_some());
        is_there.then_with(|| compare.call((*one, *other)).unwrap_or(0).cmp(&0))
    });
    Ok(places)
}
