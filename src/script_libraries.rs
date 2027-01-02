use std::borrow::Cow;
use std::cell::RefCell;
use std::io::Write;
use std::iter::once;
use std::ptr::null_mut;
use std::rc::Rc;
use std::slice;

use mlua::{
    Error, FromLuaMulti, IntoLuaMulti, Lua, MultiValue, Result, Table, Value, ffi, ffi::lua_State,
};

const SETTINGS: Settings = Settings {
    write_depth: 1000,
    read_depth: 1000,
    digits: 14,
    turns_sparse: OFF,
    sparse_ratio: 2,
    sparse_safe: 10,
    writes_invalid: OFF,
    reads_invalid: ON,
    keeps_buffer: ON,
};
const DEEPEST: usize = 2000;
const OPTIONS: &[&str] = &["off", "on", "null"];
const OFF: usize = 0;
const ON: usize = 1;
const NULL: usize = 2;
const PACKED_DEPTH: usize = 16;
const READ_DEPTH: usize = 128;
const SIZE: usize = 64 * 1024 * 1024;
const MISSING_BYTES: &str = "Missing bytes in input.";
const BAD_DATA: &str = "Bad data format in input.";
const BAD_UNICODE: &str = "Expected value but found invalid unicode escape code";
const BAD_ESCAPE: &str = "Expected value but found invalid escape code";
const OPEN_TEXT: &str = "Expected value but found unexpected end of string";
const ONE_ARGUMENT: &str = "bad argument #1 to '?' (expected 1 argument)";
const SHORT_DATA: &str = "bad argument #2 to '?' (data string too short)";
const KINDS: &[&str] = &[
    "nil",
    "boolean",
    "lightuserdata",
    "number",
    "string",
    "table",
    "function",
    "userdata",
    "thread",
];
const TOKENS: &[(&str, &str)] = &[
    ("{", "T_OBJ_BEGIN"),
    ("}", "T_OBJ_END"),
    ("[", "T_ARR_BEGIN"),
    ("]", "T_ARR_END"),
    ("\"", "T_STRING"),
    (":", "T_COLON"),
    (",", "T_COMMA"),
    ("null", "T_NULL"),
    ("true", "T_BOOLEAN"),
    ("false", "T_BOOLEAN"),
];

type Raw<T> = std::result::Result<T, &'static str>;
type Action = fn(&Lua, &[Value]) -> Result<Vec<Value>>;
type JsonAction = fn(&Lua, &[Value], &mut Settings) -> Result<Vec<Value>>;

struct Settings {
    write_depth: usize,
    read_depth: usize,
    digits: usize,
    turns_sparse: usize,
    sparse_ratio: usize,
    sparse_safe: usize,
    writes_invalid: usize,
    reads_invalid: usize,
    keeps_buffer: usize,
}

struct Shape {
    is_list: bool,
    count: usize,
    last: usize,
}

struct Reader<'a> {
    settings: &'a Settings,
    text: &'a [u8],
    place: usize,
    found: Vec<u8>,
}

struct Part {
    kind: u8,
    size: usize,
    align: usize,
    is_little: bool,
}

fn error(text: impl Into<String>) -> Error {
    Error::RuntimeError(text.into())
}

fn require(is_true: bool, text: &str) -> Result<()> {
    is_true.then_some(()).ok_or_else(|| error(text))
}

fn wrong_type(values: &[Value], place: usize, wanted: &str) -> Error {
    let found = values.get(place).map_or("no value", Value::type_name);
    let place = place + 1;
    error(format!(
        "bad argument #{place} to '?' ({wanted} expected, got {found})"
    ))
}

fn text(lua: &Lua, values: &[Value], place: usize) -> Result<Vec<u8>> {
    let value = values.get(place).cloned().unwrap_or(Value::Nil);
    let text = lua.coerce_string(value)?;
    let text = text.ok_or(wrong_type(values, place, "string"))?;
    Ok(text.as_bytes().to_vec())
}

fn read_argument(lua: &Lua, values: &[Value], place: usize) -> Result<f64> {
    let value = values.get(place).cloned().unwrap_or(Value::Nil);
    let number = lua.coerce_number(value)?;
    number.ok_or(wrong_type(values, place, "number"))
}

fn argument_or(lua: &Lua, values: &[Value], place: usize, usual: f64) -> Result<f64> {
    if values.len() <= place {
        return Ok(usual);
    }
    read_argument(lua, values, place)
}

fn string(lua: &Lua, bytes: &[u8]) -> Result<Value> {
    Ok(Value::String(lua.create_string(bytes)?))
}

pub fn number(value: &Value) -> Option<f64> {
    let whole = value.as_integer().unwrap_or(0) as f64;
    value.as_f64().or(value.is_integer().then_some(whole))
}

fn whole(number: f64) -> Option<i64> {
    let range = -2f64.powi(63)..2f64.powi(63);
    let is_whole = number.fract() == 0.0 && range.contains(&number);
    is_whole.then_some(number as i64)
}

fn take<'a>(rest: &mut &'a [u8], count: usize, text: &'static str) -> Raw<&'a [u8]> {
    let (taken, after) = rest.split_at_checked(count).ok_or(text)?;
    *rest = after;
    Ok(taken)
}

impl Shape {
    fn new() -> Shape {
        Shape {
            is_list: true,
            count: 0,
            last: 0,
        }
    }

    fn add(&mut self, key: f64) {
        let place = whole(key).unwrap_or(0).max(0) as usize;
        self.is_list &= place > 0;
        self.count += 1;
        self.last = self.last.max(place);
    }

    fn is_sparse(&self, settings: &Settings) -> bool {
        settings.sparse_ratio > 0
            && self.last > settings.sparse_safe
            && self.last > self.count.saturating_mul(settings.sparse_ratio)
    }
}

unsafe fn find_raw_shape(state: *mut lua_State) -> Shape {
    let mut shape = Shape::new();
    unsafe {
        ffi::lua_pushnil(state);
        while ffi::lua_next(state, -2) != 0 {
            let is_number = ffi::lua_type(state, -2) == ffi::LUA_TNUMBER;
            shape.add(if is_number {
                ffi::lua_tonumber(state, -2)
            } else {
                0.0
            });
            ffi::lua_pop(state, 1);
        }
    }
    shape
}

pub fn run_raw<R: FromLuaMulti>(
    lua: &Lua,
    values: impl IntoLuaMulti,
    action: impl FnOnce(*mut lua_State) -> Result<()>,
) -> Result<R> {
    let mut result = Ok(());
    let value = unsafe {
        lua.exec_raw(values, |state| {
            result = action(state);
            ffi::lua_settop(state, 1);
        })
    }?;
    result?;
    Ok(value)
}

pub unsafe fn read_raw_text<'a>(state: *mut lua_State, place: i32) -> &'a [u8] {
    let mut length = 0;
    unsafe {
        let start = ffi::lua_tolstring(state, place, &mut length);
        slice::from_raw_parts(start.cast::<u8>(), length)
    }
}

fn write_json_text(text: &[u8], output: &mut Vec<u8>) {
    output.push(b'"');
    for byte in text {
        match byte {
            b'"' | b'\\' | b'/' => output.extend([b'\\', *byte]),
            b'\n' => output.extend(b"\\n"),
            b'\r' => output.extend(b"\\r"),
            b'\t' => output.extend(b"\\t"),
            8 => output.extend(b"\\b"),
            12 => output.extend(b"\\f"),
            0..32 | 127 => output.extend(format!("\\u{byte:04x}").into_bytes()),
            _ => output.push(*byte),
        }
    }
    output.push(b'"');
}

fn write_json_number(number: f64, settings: &Settings, output: &mut Vec<u8>) -> Result<()> {
    if !number.is_finite() {
        require(
            settings.writes_invalid != OFF,
            "Cannot serialise number: must not be NaN or Inf",
        )?;
        if settings.writes_invalid == NULL {
            output.extend(b"null");
            return Ok(());
        }
    }
    let whole = number as i64;
    let limit = 10u64.pow(settings.digits as u32);
    if (whole as f64).to_bits() == number.to_bits() && whole.unsigned_abs() < limit {
        return Ok(write!(output, "{whole}")?);
    }
    let number = if number.is_nan() { f64::NAN } else { number };
    let digits = settings.digits as libc::c_int;
    let mut shown = [0; 32];
    let start = shown.as_mut_ptr().cast();
    let length = unsafe { libc::snprintf(start, shown.len(), c"%.*g".as_ptr(), digits, number) };
    output.extend(&shown[..length as usize]);
    Ok(())
}

unsafe fn write_json(
    state: *mut lua_State,
    depth: usize,
    settings: &Settings,
    output: &mut Vec<u8>,
) -> Result<()> {
    require(output.len() < SIZE, "the result is too large")?;
    unsafe {
        match ffi::lua_type(state, -1) {
            ffi::LUA_TNIL | ffi::LUA_TLIGHTUSERDATA => output.extend(b"null"),
            ffi::LUA_TBOOLEAN if ffi::lua_toboolean(state, -1) == 0 => output.extend(b"false"),
            ffi::LUA_TBOOLEAN => output.extend(b"true"),
            ffi::LUA_TNUMBER => {
                write_json_number(ffi::lua_tonumber(state, -1), settings, output)?;
            }
            ffi::LUA_TSTRING => write_json_text(read_raw_text(state, -1), output),
            ffi::LUA_TTABLE => write_json_table(state, depth + 1, settings, output)?,
            kind => {
                let kind = KINDS[kind as usize];
                let text = format!("Cannot serialise {kind}: type not supported");
                return Err(error(text));
            }
        }
    }
    Ok(())
}

unsafe fn write_json_table(
    state: *mut lua_State,
    depth: usize,
    settings: &Settings,
    output: &mut Vec<u8>,
) -> Result<()> {
    if depth > settings.write_depth.min(DEEPEST) {
        let text = format!("Cannot serialise, excessive nesting ({depth})");
        return Err(error(text));
    }
    unsafe {
        ffi::luaL_checkstack(state, 4, c"".as_ptr());
        let shape = find_raw_shape(state);
        let is_sparse = shape.is_sparse(settings);
        if shape.is_list && shape.count > 0 && !(is_sparse && settings.turns_sparse == ON) {
            require(
                !is_sparse,
                "Cannot serialise table: excessively sparse array",
            )?;
            return write_json_list(state, &shape, depth, settings, output);
        }
        write_json_fields(state, depth, settings, output)
    }
}

unsafe fn write_json_list(
    state: *mut lua_State,
    shape: &Shape,
    depth: usize,
    settings: &Settings,
    output: &mut Vec<u8>,
) -> Result<()> {
    for place in 1..=shape.last {
        output.push(if place == 1 { b'[' } else { b',' });
        unsafe {
            ffi::lua_rawgeti(state, -1, place as _);
            write_json(state, depth, settings, output)?;
            ffi::lua_pop(state, 1);
        }
    }
    output.push(b']');
    Ok(())
}

unsafe fn write_json_key(
    state: *mut lua_State,
    settings: &Settings,
    output: &mut Vec<u8>,
) -> Result<()> {
    let kind = unsafe { ffi::lua_type(state, -2) };
    if kind != ffi::LUA_TNUMBER && kind != ffi::LUA_TSTRING {
        let kind = KINDS[kind as usize];
        let text = format!("Cannot serialise {kind}: table key must be a number or string");
        return Err(error(text));
    }
    if kind == ffi::LUA_TSTRING {
        write_json_text(unsafe { read_raw_text(state, -2) }, output);
        return Ok(());
    }
    output.push(b'"');
    write_json_number(unsafe { ffi::lua_tonumber(state, -2) }, settings, output)?;
    output.push(b'"');
    Ok(())
}

unsafe fn write_json_fields(
    state: *mut lua_State,
    depth: usize,
    settings: &Settings,
    output: &mut Vec<u8>,
) -> Result<()> {
    let mut mark = b'{';
    unsafe {
        ffi::lua_pushnil(state);
        while ffi::lua_next(state, -2) != 0 {
            output.push(mark);
            write_json_key(state, settings, output)?;
            output.push(b':');
            write_json(state, depth, settings, output)?;
            ffi::lua_pop(state, 1);
            mark = b',';
        }
    }
    output.extend(if mark == b'{' { &b"{}"[..] } else { b"}" });
    Ok(())
}

fn count_digits(text: &[u8]) -> usize {
    text.iter().take_while(|byte| byte.is_ascii_digit()).count()
}

fn starts_like(text: &[u8], word: &str) -> bool {
    let start = text.get(..word.len()).unwrap_or(text);
    start.eq_ignore_ascii_case(word.as_bytes())
}

fn read_number(text: &[u8]) -> Option<(f64, usize)> {
    let signs = usize::from(text.starts_with(b"-") || text.starts_with(b"+"));
    let sign = if text.starts_with(b"-") { -1.0 } else { 1.0 };
    let body = &text[signs..];
    for word in ["infinity", "inf", "nan"] {
        if starts_like(body, word) {
            let number = word.parse::<f64>().ok()?;
            return Some((sign * number, signs + word.len()));
        }
    }
    if starts_like(body, "0x") {
        let digits = body[2..]
            .iter()
            .map_while(|byte| (*byte as char).to_digit(16));
        let length = digits.clone().count();
        let number = digits.fold(0.0, |number, digit| number * 16.0 + f64::from(digit));
        return Some((sign * number, signs + 2 + length));
    }
    let mut end = count_digits(body);
    if end > 0 && body.get(end) == Some(&b'.') {
        end += 1 + count_digits(&body[end + 1..]);
    }
    if let [b'e' | b'E', rest @ ..] = &body[end..] {
        let signs = usize::from(matches!(rest, [b'+' | b'-', ..]));
        let digits = count_digits(&rest[signs..]);
        end += (1 + signs + digits) * usize::from(digits > 0);
    }
    let number = str::from_utf8(&body[..end]).ok()?.parse::<f64>().ok()?;
    Some((sign * number, signs + end))
}

fn is_usual_number(text: &[u8]) -> bool {
    let body = text.strip_prefix(b"-").unwrap_or(text);
    let is_unusual = matches!(body, [b'0', b'0'..=b'9' | b'x' | b'X', ..]);
    !is_unusual && body.first().is_some_and(u8::is_ascii_digit)
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.text[self.place..]
    }

    fn fail_here(&self, text: &str) -> Error {
        error(format!("{text} at character {}", self.place + 1))
    }

    fn starts(&mut self, word: &str) -> bool {
        self.place = self.text.len() - self.rest().trim_ascii_start().len();
        let is_there = self.rest().starts_with(word.as_bytes());
        self.place += word.len() * usize::from(is_there);
        is_there
    }

    fn expect(&mut self, word: &str, wanted: &str) -> Result<()> {
        let is_there = self.starts(word);
        is_there
            .then_some(())
            .ok_or_else(|| self.unexpected(wanted))
    }

    fn read_number(&self) -> Option<(f64, usize)> {
        let is_read = self.settings.reads_invalid == ON || is_usual_number(self.rest());
        is_read.then(|| read_number(self.rest())).flatten()
    }

    fn unexpected(&self, wanted: &str) -> Error {
        let rest = self.rest();
        let mut tokens = TOKENS.iter();
        let token = tokens.find(|(word, _)| rest.starts_with(word.as_bytes()));
        let is_number = self.read_number().is_some();
        let found = match rest {
            [] => "T_END",
            _ if is_number => "T_NUMBER",
            [b'-' | b'0'..=b'9', ..] => "invalid number",
            [b'+', ..] if self.settings.reads_invalid == ON => "invalid number",
            _ => token.map_or("invalid token", |(_, name)| name),
        };
        self.fail_here(&format!("Expected {wanted} but found {found}"))
    }

    fn read_unit(&self, place: usize) -> Option<u32> {
        let digits = self.text.get(self.place + place..)?.strip_prefix(b"\\u")?;
        let mut digits = digits.get(..4)?.iter();
        digits.try_fold(0, |unit, digit| {
            Some(unit * 16 + (*digit as char).to_digit(16)?)
        })
    }

    fn read_letter(&self) -> Option<(char, usize)> {
        let first = self.read_unit(0)?;
        let second = self.read_unit(6).unwrap_or(0);
        if (0xd800..0xdc00).contains(&first) && (0xdc00..0xe000).contains(&second) {
            let letter = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
            return Some((char::from_u32(letter)?, 12));
        }
        Some((char::from_u32(first)?, 6))
    }

    fn read_text(&mut self) -> Result<()> {
        self.found.clear();
        loop {
            match *self.rest() {
                [] | [0, ..] => return Err(self.fail_here(OPEN_TEXT)),
                [b'"', ..] => {
                    self.place += 1;
                    return Ok(());
                }
                [b'\\', b'u', ..] => {
                    let letter = self
                        .read_letter()
                        .ok_or_else(|| self.fail_here(BAD_UNICODE));
                    let (letter, length) = letter?;
                    self.found
                        .extend(letter.encode_utf8(&mut [0; 4]).as_bytes());
                    self.place += length;
                }
                [b'\\', ref rest @ ..] => {
                    let mut known = b"\"\\/bfnrt".iter().zip(b"\"\\/\x08\x0c\n\r\t");
                    let found = known.find(|(mark, _)| rest.first() == Some(mark));
                    let (_, byte) = found.ok_or_else(|| self.fail_here(BAD_ESCAPE))?;
                    self.found.push(*byte);
                    self.place += 2;
                }
                ref rest => {
                    let is_plain = |byte: &&u8| !matches!(byte, 0 | b'"' | b'\\');
                    let length = rest.iter().take_while(is_plain).count();
                    self.found.extend(&rest[..length]);
                    self.place += length;
                }
            }
        }
    }

    fn check_depth(&self, depth: usize) -> Result<()> {
        if depth > self.settings.read_depth.min(DEEPEST) {
            let text = format!("Found too many nested data structures ({depth})");
            return Err(error(format!("{text} at character {}", self.place)));
        }
        Ok(())
    }

    unsafe fn push_text(&mut self, state: *mut lua_State) -> Result<()> {
        self.read_text()?;
        let start = self.found.as_ptr().cast();
        unsafe { ffi::lua_pushlstring(state, start, self.found.len()) };
        Ok(())
    }

    unsafe fn push_value(&mut self, state: *mut lua_State, depth: usize) -> Result<()> {
        unsafe {
            if self.starts("{") {
                return self.push_fields(state, depth + 1);
            }
            if self.starts("[") {
                return self.push_list(state, depth + 1);
            }
            if self.starts("\"") {
                return self.push_text(state);
            }
            if self.starts("null") {
                ffi::lua_pushlightuserdata(state, null_mut());
                return Ok(());
            }
            for (word, value) in [("true", 1), ("false", 0)] {
                if self.starts(word) {
                    ffi::lua_pushboolean(state, value);
                    return Ok(());
                }
            }
        }
        let number = self.read_number();
        let (number, length) = number.ok_or_else(|| self.unexpected("value"))?;
        self.place += length;
        unsafe { ffi::lua_pushnumber(state, number) };
        Ok(())
    }

    unsafe fn push_table(&self, state: *mut lua_State, depth: usize) -> Result<()> {
        self.check_depth(depth)?;
        unsafe {
            ffi::luaL_checkstack(state, 4, c"".as_ptr());
            ffi::lua_newtable(state);
        }
        Ok(())
    }

    unsafe fn push_fields(&mut self, state: *mut lua_State, depth: usize) -> Result<()> {
        unsafe { self.push_table(state, depth)? };
        if self.starts("}") {
            return Ok(());
        }
        loop {
            self.expect("\"", "object key string")?;
            unsafe { self.push_text(state)? };
            self.expect(":", "colon")?;
            unsafe {
                self.push_value(state, depth)?;
                ffi::lua_rawset(state, -3);
            }
            if self.starts("}") {
                return Ok(());
            }
            self.expect(",", "comma or object end")?;
        }
    }

    unsafe fn push_list(&mut self, state: *mut lua_State, depth: usize) -> Result<()> {
        unsafe { self.push_table(state, depth)? };
        if self.starts("]") {
            return Ok(());
        }
        let mut place = 1;
        loop {
            unsafe {
                self.push_value(state, depth)?;
                ffi::lua_rawseti(state, -2, place);
            }
            if self.starts("]") {
                return Ok(());
            }
            self.expect(",", "comma or array end")?;
            place += 1;
        }
    }
}

fn encode(lua: &Lua, values: &[Value], settings: &mut Settings) -> Result<Vec<Value>> {
    require(values.len() == 1, ONE_ARGUMENT)?;
    let mut output = Vec::new();
    run_raw::<()>(lua, &values[0], |state| unsafe {
        write_json(state, 0, settings, &mut output)
    })?;
    Ok(vec![string(lua, &output)?])
}

fn decode(lua: &Lua, values: &[Value], settings: &mut Settings) -> Result<Vec<Value>> {
    require(values.len() == 1, ONE_ARGUMENT)?;
    let text = text(lua, values, 0)?;
    let mut reader = Reader {
        settings,
        text: &text,
        place: 0,
        found: Vec::new(),
    };
    let value = run_raw(lua, (), |state| unsafe { reader.push_value(state, 0) })?;
    reader.starts("");
    let is_done = reader.rest().is_empty();
    is_done
        .then_some(())
        .ok_or_else(|| reader.unexpected("the end"))?;
    Ok(vec![value])
}

fn take_at_most(values: &[Value], count: usize) -> Result<()> {
    let place = count + 1;
    let text = format!("bad argument #{place} to '?' (found too many arguments)");
    require(values.len() <= count, &text)
}

fn set_whole(
    lua: &Lua,
    values: &[Value],
    place: usize,
    (least, most): (i32, i32),
    setting: &mut usize,
) -> Result<Value> {
    if values.get(place).is_some_and(|value| !value.is_nil()) {
        let number = read_argument(lua, values, place)? as i64 as i32;
        let text = format!("bad argument #1 to '?' (expected integer between {least} and {most})");
        require((least..=most).contains(&number), &text)?;
        *setting = number as usize;
    }
    Ok(Value::Number(*setting as f64))
}

fn set_option(lua: &Lua, values: &[Value], count: usize, setting: &mut usize) -> Result<Value> {
    match values.first() {
        None | Some(Value::Nil) => {}
        Some(Value::Boolean(is_on)) => *setting = usize::from(*is_on),
        Some(_) => {
            let text = text(lua, values, 0)?;
            let mut options = OPTIONS[..count].iter();
            let option = options.position(|option| option.as_bytes() == text);
            let text = String::from_utf8_lossy(&text);
            let wrong = error(format!("bad argument #1 to '?' (invalid option '{text}')"));
            *setting = option.ok_or(wrong)?;
        }
    }
    if *setting == NULL {
        return string(lua, b"null");
    }
    Ok(Value::Boolean(*setting == ON))
}

fn set_one_whole(
    lua: &Lua,
    values: &[Value],
    most: i32,
    setting: &mut usize,
) -> Result<Vec<Value>> {
    take_at_most(values, 1)?;
    Ok(vec![set_whole(lua, values, 0, (1, most), setting)?])
}

fn set_one_option(
    lua: &Lua,
    values: &[Value],
    count: usize,
    setting: &mut usize,
) -> Result<Vec<Value>> {
    take_at_most(values, 1)?;
    Ok(vec![set_option(lua, values, count, setting)?])
}

fn set_sparse(lua: &Lua, values: &[Value], settings: &mut Settings) -> Result<Vec<Value>> {
    take_at_most(values, 3)?;
    let range = (0, i32::MAX);
    Ok(vec![
        set_option(lua, values, 2, &mut settings.turns_sparse)?,
        set_whole(lua, values, 1, range, &mut settings.sparse_ratio)?,
        set_whole(lua, values, 2, range, &mut settings.sparse_safe)?,
    ])
}

fn write_length(count: usize, few: (usize, u8), marks: [u8; 3], output: &mut Vec<u8>) {
    let bytes = (count as u32).to_be_bytes();
    match count {
        _ if count < few.0 => output.push(few.1 | count as u8),
        0..256 if marks[0] != 0 => output.extend([marks[0], bytes[3]]),
        0..65536 => output.extend([marks[1], bytes[2], bytes[3]]),
        _ => output.extend([&[marks[2]], &bytes[..]].concat()),
    }
}

fn write_number(number: f64, output: &mut Vec<u8>) {
    let Some(whole) = whole(number) else {
        let short = number as f32;
        if f64::from(short) == number {
            output.push(0xca);
            output.extend(short.to_be_bytes());
        } else {
            output.push(0xcb);
            output.extend(number.to_be_bytes());
        }
        return;
    };
    let (mark, length) = match whole {
        -32..128 => (None, 1),
        128..256 => (Some(0xcc), 1),
        256..65536 => (Some(0xcd), 2),
        65536..0x1_0000_0000 => (Some(0xce), 4),
        0x1_0000_0000.. => (Some(0xcf), 8),
        -128.. => (Some(0xd0), 1),
        -32768.. => (Some(0xd1), 2),
        -0x8000_0000.. => (Some(0xd2), 4),
        _ => (Some(0xd3), 8),
    };
    output.extend(mark);
    output.extend(&whole.to_be_bytes()[8 - length..]);
}

unsafe fn write_packed(state: *mut lua_State, depth: usize, output: &mut Vec<u8>) -> Raw<()> {
    let has_room = output.len() < SIZE;
    has_room.then_some(()).ok_or("the result is too large")?;
    unsafe {
        match ffi::lua_type(state, -1) {
            ffi::LUA_TBOOLEAN => output.push(0xc2 + ffi::lua_toboolean(state, -1) as u8),
            ffi::LUA_TNUMBER => write_number(ffi::lua_tonumber(state, -1), output),
            ffi::LUA_TSTRING => {
                let text = read_raw_text(state, -1);
                write_length(text.len(), (32, 0xa0), [0xd9, 0xda, 0xdb], output);
                output.extend(text);
            }
            ffi::LUA_TTABLE if depth < PACKED_DEPTH => {
                write_packed_table(state, depth + 1, output)?;
            }
            _ => output.push(0xc0),
        }
    }
    Ok(())
}

unsafe fn write_packed_table(state: *mut lua_State, depth: usize, output: &mut Vec<u8>) -> Raw<()> {
    unsafe {
        let shape = find_raw_shape(state);
        if shape.is_list && shape.count == shape.last {
            write_length(shape.count, (16, 0x90), [0, 0xdc, 0xdd], output);
            for place in 1..=shape.count {
                ffi::lua_rawgeti(state, -1, place as _);
                write_packed(state, depth, output)?;
                ffi::lua_pop(state, 1);
            }
            return Ok(());
        }
        write_length(shape.count, (16, 0x80), [0, 0xde, 0xdf], output);
        ffi::lua_pushnil(state);
        while ffi::lua_next(state, -2) != 0 {
            ffi::lua_pushvalue(state, -2);
            write_packed(state, depth, output)?;
            ffi::lua_pop(state, 1);
            write_packed(state, depth, output)?;
            ffi::lua_pop(state, 1);
        }
    }
    Ok(())
}

fn write_packed_value(lua: &Lua, value: &Value, output: &mut Vec<u8>) -> Result<()> {
    run_raw(lua, value, |state| unsafe {
        ffi::luaL_checkstack(state, 4 * PACKED_DEPTH as i32, c"".as_ptr());
        write_packed(state, 0, output).map_err(error)
    })
}

fn read_whole(bytes: &[u8], is_signed: bool) -> f64 {
    let is_negative = is_signed && bytes.first().is_some_and(|byte| *byte > 127);
    let start = -i64::from(is_negative);
    let bytes = bytes.iter();
    let number = bytes.fold(start, |number, byte| number << 8 | i64::from(*byte));
    if is_signed {
        number as f64
    } else {
        number as u64 as f64
    }
}

fn read_float(bytes: &[u8]) -> f64 {
    match bytes.try_into() {
        Ok(bytes) => f32::from_be_bytes(bytes).into(),
        Err(_) => bytes.try_into().map_or(0.0, f64::from_be_bytes),
    }
}

unsafe fn push_packed(state: *mut lua_State, rest: &mut &[u8], depth: usize) -> Raw<()> {
    let is_flat = depth < READ_DEPTH;
    is_flat.then_some(()).ok_or("too many nested values")?;
    let mark = take(rest, 1, MISSING_BYTES)?[0];
    let mut size = |first: u8| take(rest, 1 << (mark - first), MISSING_BYTES);
    let number = match mark {
        0..0x80 => mark.into(),
        0xe0.. => (mark as i8).into(),
        0xc0 => {
            unsafe { ffi::lua_pushnil(state) };
            return Ok(());
        }
        0xc2 | 0xc3 => {
            unsafe { ffi::lua_pushboolean(state, i32::from(mark == 0xc3)) };
            return Ok(());
        }
        0xca | 0xcb => read_float(size(0xc8)?),
        0xcc..=0xcf => read_whole(size(0xcc)?, mark == 0xcf),
        0xd0..=0xd3 => read_whole(size(0xd0)?, true),
        0x80..0xa0 => (mark & 15).into(),
        0xa0..0xc0 => (mark & 31).into(),
        0xd9..=0xdb => read_whole(size(0xd9)?, false),
        0xdc | 0xdd => read_whole(size(0xdb)?, false),
        0xde | 0xdf => read_whole(size(0xdd)?, false),
        _ => return Err(BAD_DATA),
    };
    let count = number as usize;
    match mark {
        0xa0..0xc0 | 0xd9..=0xdb => {
            let text = take(rest, count, MISSING_BYTES)?;
            unsafe { ffi::lua_pushlstring(state, text.as_ptr().cast(), count) };
        }
        0x90..0xa0 | 0xdc | 0xdd => unsafe { push_packed_list(state, rest, count, depth + 1)? },
        0x80..0x90 | 0xde | 0xdf => unsafe { push_packed_fields(state, rest, count, depth + 1)? },
        _ => unsafe { ffi::lua_pushnumber(state, number) },
    }
    Ok(())
}

unsafe fn push_packed_list(
    state: *mut lua_State,
    rest: &mut &[u8],
    count: usize,
    depth: usize,
) -> Raw<()> {
    unsafe { ffi::lua_newtable(state) };
    for place in 1..=count {
        unsafe {
            push_packed(state, rest, depth)?;
            ffi::lua_rawseti(state, -2, place as _);
        }
    }
    Ok(())
}

unsafe fn push_packed_fields(
    state: *mut lua_State,
    rest: &mut &[u8],
    count: usize,
    depth: usize,
) -> Raw<()> {
    unsafe { ffi::lua_newtable(state) };
    for _ in 0..count {
        unsafe {
            push_packed(state, rest, depth)?;
            push_packed(state, rest, depth)?;
            if ffi::lua_type(state, -2) == ffi::LUA_TNIL || ffi::lua_rawequal(state, -2, -2) == 0 {
                return Err("table index is nil");
            }
            ffi::lua_rawset(state, -3);
        }
    }
    Ok(())
}

fn read_packed(lua: &Lua, rest: &mut &[u8]) -> Result<Value> {
    run_raw(lua, (), |state| unsafe {
        ffi::luaL_checkstack(state, 3 * READ_DEPTH as i32, c"".as_ptr());
        push_packed(state, rest, 0).map_err(error)
    })
}

fn pack(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    require(
        !values.is_empty(),
        "bad argument #0 to '?' (MessagePack pack needs input.)",
    )?;
    let mut output = Vec::new();
    for value in values {
        write_packed_value(lua, value, &mut output)?;
    }
    Ok(vec![string(lua, &output)?])
}

fn unpack_some(lua: &Lua, text: &[u8], limit: f64, offset: f64) -> Result<Vec<Value>> {
    let length = text.len();
    require(
        limit >= 0.0 && offset >= 0.0 && offset <= length as f64,
        &format!("Invalid request to unpack with offset of {offset} and limit of {length}."),
    )?;
    let is_all = limit == 0.0 && offset == 0.0;
    let mut rest = &text[offset as usize..];
    let mut found = Vec::new();
    while !rest.is_empty() && (is_all || (found.len() as f64) < limit) {
        found.push(read_packed(lua, &mut rest)?);
    }
    if !is_all {
        let next = if rest.is_empty() {
            -1.0
        } else {
            (length - rest.len()) as f64
        };
        found.insert(0, Value::Number(next));
    }
    Ok(found)
}

fn unpack(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    unpack_some(lua, &text(lua, values, 0)?, 0.0, 0.0)
}

fn unpack_one(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let offset = argument_or(lua, values, 1, 0.0)?;
    unpack_some(lua, &text(lua, values, 0)?, 1.0, offset)
}

fn unpack_limit(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let limit = read_argument(lua, values, 1)?;
    let offset = argument_or(lua, values, 2, 0.0)?;
    unpack_some(lua, &text(lua, values, 0)?, limit, offset)
}

fn read_format(format: &[u8]) -> Result<Vec<Part>> {
    let (mut parts, mut rest, mut is_little, mut align) = (Vec::new(), format, true, 1);
    while let [kind, after @ ..] = rest {
        rest = after;
        let mut size = match kind {
            b'b' | b'B' | b'x' | b'c' => 1,
            b'h' | b'H' => 2,
            b'f' | b'i' | b'I' => 4,
            b'l' | b'L' | b'T' | b'd' | b'!' => 8,
            _ => 0,
        };
        let digits = count_digits(rest);
        if digits > 0 && b"iIc!".contains(kind) {
            let number = str::from_utf8(&rest[..digits]).unwrap_or_default();
            let number = number.parse::<u32>().ok();
            let number = number.filter(|number| *number <= i32::MAX as u32);
            size = number.ok_or(error("integral size overflow"))? as usize;
            rest = &rest[digits..];
        }
        match kind {
            b' ' => continue,
            b'<' | b'>' => {
                is_little = *kind == b'<';
                continue;
            }
            b'!' => {
                require(
                    size.is_power_of_two(),
                    &format!("alignment {size} is not a power of 2"),
                )?;
                align = size;
                continue;
            }
            _ => {}
        }
        require(
            size <= 32 || *kind == b'c',
            &format!("integral size {size} is larger than limit of 32"),
        )?;
        parts.push(Part {
            kind: *kind,
            size,
            align,
            is_little,
        });
    }
    Ok(parts)
}

impl Part {
    fn gap(&self, length: usize) -> usize {
        let size = self.size.min(self.align);
        if size < 2 || self.kind == b'c' {
            return 0;
        }
        (size - (length & (size - 1))) & (size - 1)
    }

    fn check(&self) -> Result<()> {
        let kind = self.kind.escape_ascii();
        require(
            b"bBhHiIlLTfdxsc".contains(&self.kind),
            &format!("bad argument #1 to '?' (invalid format option '{kind}')"),
        )
    }

    fn turn<'a>(&self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        if self.is_little {
            return bytes.iter().rev().copied().collect();
        }
        bytes.into()
    }
}

fn struct_size(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let mut size = 0;
    for part in read_format(&text(lua, values, 0)?)? {
        let shown = if part.kind == b's' { "s" } else { "c0" };
        require(
            part.kind != b's' && (part.kind != b'c' || part.size > 0),
            &format!("bad argument #1 to '?' (option '{shown}' has no fixed size)"),
        )?;
        size += part.gap(size) + part.size;
    }
    Ok(vec![Value::Number(size as f64)])
}

fn struct_pack(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let format = text(lua, values, 0)?;
    let values = [values, &[Value::Nil]].concat();
    let mut output = Vec::new();
    let mut place = 0;
    for part in read_format(&format)? {
        part.check()?;
        require(output.len() < SIZE, "the result is too large")?;
        output.resize(output.len() + part.gap(output.len()), 0);
        if part.kind == b'x' {
            output.push(0);
            continue;
        }
        place += 1;
        if matches!(part.kind, b's' | b'c') {
            let text = text(lua, &values, place)?;
            let length = [part.size, text.len()][usize::from(part.size == 0)];
            let short = format!("bad argument #{} to '?' (string too short)", place + 2);
            output.extend(text.get(..length).ok_or(error(short))?);
            if part.kind == b's' {
                output.push(0);
            }
            continue;
        }
        let number = read_argument(lua, &values, place)?;
        let bytes = match part.kind {
            b'f' => (number as f32).to_be_bytes().to_vec(),
            b'd' => number.to_be_bytes().to_vec(),
            _ => {
                let bytes = (number as i128 as u64 as u128).to_be_bytes();
                [&[0; 16], &bytes[..]].concat()[32 - part.size..].to_vec()
            }
        };
        output.extend(&*part.turn(&bytes));
    }
    Ok(vec![string(lua, &output)?])
}

fn struct_unpack(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let data = text(lua, values, 1)?;
    let start = argument_or(lua, values, 2, 1.0)?;
    require(
        start != 0.0,
        "bad argument #3 to '?' (offset must be 1 or greater)",
    )?;
    let start = if start > 0.0 {
        start as usize - 1
    } else {
        usize::MAX
    };
    let mut rest = &*data;
    take(&mut rest, start, SHORT_DATA).map_err(error)?;
    let mut found = Vec::new();
    for part in read_format(&text(lua, values, 0)?)? {
        part.check()?;
        let gap = part.gap(data.len() - rest.len());
        take(&mut rest, gap, SHORT_DATA).map_err(error)?;
        let size = match (part.kind, part.size) {
            (b's', _) => {
                let end = rest.iter().position(|byte| *byte == 0);
                end.ok_or(error("unfinished string in data"))?
            }
            (b'c', 0) => {
                let size = found.pop().as_ref().and_then(number).and_then(whole);
                size.ok_or(error("format 'c0' needs a previous size"))? as usize
            }
            (_, size) => size,
        };
        let bytes = take(&mut rest, size, SHORT_DATA).map_err(error)?;
        match part.kind {
            b'x' => {}
            b's' => {
                found.push(string(lua, bytes)?);
                rest = &rest[1..];
            }
            b'c' => found.push(string(lua, bytes)?),
            b'f' | b'd' => found.push(Value::Number(read_float(&part.turn(bytes)))),
            kind => {
                let number = read_whole(&part.turn(bytes), kind.is_ascii_lowercase());
                found.push(Value::Number(number));
            }
        }
    }
    found.push(Value::Number((data.len() - rest.len() + 1) as f64));
    Ok(found)
}

fn bits(lua: &Lua, values: &[Value], place: usize) -> Result<u32> {
    let number = read_argument(lua, values, place)?;
    Ok(number.round_ties_even() as i128 as u32)
}

fn combine(lua: &Lua, values: &[Value], action: fn(u32, u32) -> u32) -> Result<Vec<Value>> {
    let mut result = bits(lua, values, 0)?;
    for place in 1..values.len() {
        result = action(result, bits(lua, values, place)?);
    }
    signed(result)
}

fn shift(lua: &Lua, values: &[Value], action: fn(u32, u32) -> u32) -> Result<Vec<Value>> {
    signed(action(bits(lua, values, 0)?, bits(lua, values, 1)? & 31))
}

fn signed(bits: u32) -> Result<Vec<Value>> {
    Ok(vec![Value::Number((bits as i32).into())])
}

fn hexadecimal(lua: &Lua, values: &[Value]) -> Result<Vec<Value>> {
    let mut shown = format!("{:08x}", bits(lua, values, 0)?);
    let digits = argument_or(lua, values, 1, 8.0)? as i32;
    if digits < 0 {
        shown.make_ascii_uppercase();
    }
    let start = 8 - digits.unsigned_abs().min(8) as usize;
    Ok(vec![string(lua, &shown.as_bytes()[start..])?])
}

const JSON: &[(&str, JsonAction)] = &[
    ("encode", encode),
    ("decode", decode),
    ("encode_max_depth", |lua, values, settings| {
        set_one_whole(lua, values, i32::MAX, &mut settings.write_depth)
    }),
    ("decode_max_depth", |lua, values, settings| {
        set_one_whole(lua, values, i32::MAX, &mut settings.read_depth)
    }),
    ("encode_number_precision", |lua, values, settings| {
        set_one_whole(lua, values, 14, &mut settings.digits)
    }),
    ("encode_sparse_array", set_sparse),
    ("encode_invalid_numbers", |lua, values, settings| {
        set_one_option(lua, values, 3, &mut settings.writes_invalid)
    }),
    ("decode_invalid_numbers", |lua, values, settings| {
        set_one_option(lua, values, 2, &mut settings.reads_invalid)
    }),
    ("encode_keep_buffer", |lua, values, settings| {
        set_one_option(lua, values, 2, &mut settings.keeps_buffer)
    }),
    ("reset", |_, _, settings| {
        *settings = SETTINGS;
        Ok(Vec::new())
    }),
];

const LIBRARIES: &[(&str, &[(&str, Action)])] = &[
    (
        "cmsgpack",
        &[
            ("pack", pack),
            ("unpack", unpack),
            ("unpack_one", unpack_one),
            ("unpack_limit", unpack_limit),
        ],
    ),
    (
        "struct",
        &[
            ("pack", struct_pack),
            ("unpack", struct_unpack),
            ("size", struct_size),
        ],
    ),
    (
        "bit",
        &[
            ("band", |lua, values| combine(lua, values, |a, b| a & b)),
            ("bor", |lua, values| combine(lua, values, |a, b| a | b)),
            ("bxor", |lua, values| combine(lua, values, |a, b| a ^ b)),
            ("bnot", |lua, values| signed(!bits(lua, values, 0)?)),
            ("lshift", |lua, values| shift(lua, values, |a, b| a << b)),
            ("rshift", |lua, values| shift(lua, values, |a, b| a >> b)),
            ("arshift", |lua, values| {
                shift(lua, values, |a, b| (a as i32 >> b) as u32)
            }),
            ("rol", |lua, values| shift(lua, values, u32::rotate_left)),
            ("ror", |lua, values| shift(lua, values, u32::rotate_right)),
            ("tobit", |lua, values| signed(bits(lua, values, 0)?)),
            ("bswap", |lua, values| {
                signed(bits(lua, values, 0)?.swap_bytes())
            }),
            ("tohex", hexadecimal),
        ],
    ),
];

fn answer(lua: &Lua, name: &str, result: Result<Vec<Value>>) -> Result<MultiValue> {
    match result {
        Err(Error::RuntimeError(error)) => {
            let shown = error.replacen("'?'", &format!("'{name}'"), 1);
            let error = string(lua, shown.as_bytes())?;
            Ok(MultiValue::from_iter([Value::Boolean(false), error]))
        }
        result => Ok(once(Value::Boolean(true)).chain(result?).collect()),
    }
}

fn make_json(lua: &Lua) -> Result<Table> {
    let settings = Rc::new(RefCell::new(SETTINGS));
    let table = lua.create_table()?;
    for (name, action) in JSON {
        let settings = settings.clone();
        let run = lua.create_function(move |lua, values: MultiValue| {
            let values: Vec<_> = values.into_iter().collect();
            let result = action(lua, &values, &mut settings.borrow_mut());
            answer(lua, name, result)
        })?;
        table.set(*name, run)?;
    }
    table.set("null", Value::NULL)?;
    Ok(table)
}

pub fn add(lua: &Lua) -> Result<()> {
    for (library, actions) in LIBRARIES {
        let table = lua.create_table()?;
        for (name, action) in *actions {
            let run = lua.create_function(move |lua, values: MultiValue| {
                let values: Vec<_> = values.into_iter().collect();
                answer(lua, name, action(lua, &values))
            })?;
            table.set(*name, run)?;
        }
        lua.globals().set(*library, table)?;
    }
    let make_json = lua.create_function(|lua, ()| make_json(lua))?;
    lua.globals().set("makejson", make_json)
}
