const LONG_SIGNS: [&[u8]; 6] = [b"...", b"..", b"==", b"~=", b"<=", b">="];
const SHORT_SIGNS: &[u8] = b"+-*/%^#<>=(){}[];:,.";

#[derive(Clone, Copy, PartialEq)]
pub enum Word<'a> {
    Name(&'a [u8]),
    Text(&'a [u8]),
    Sign(&'a [u8]),
    Number,
}

impl Word<'_> {
    pub fn is_plain(&self) -> bool {
        matches!(self, Word::Text(text) if text.iter().all(is_in_name))
    }
}

pub fn read_words(mut text: &[u8]) -> Option<Vec<Word<'_>>> {
    let mut words = Vec::new();
    while let Some(first) = text.first() {
        if let Some(comment) = text.strip_prefix(b"--") {
            text = skip_comment(comment)?;
        } else if first.is_ascii_whitespace() || *first == b'\x0b' {
            text = &text[1..];
        } else {
            let (word, rest) = read_word(text)?;
            words.push(word);
            text = rest;
        }
    }
    Some(words)
}

fn split_while(text: &[u8], is_part: impl Fn(&u8) -> bool) -> (&[u8], &[u8]) {
    let end = text.iter().position(|byte| !is_part(byte));
    text.split_at(end.unwrap_or(text.len()))
}

fn is_in_name(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}

fn skip_comment(text: &[u8]) -> Option<&[u8]> {
    match find_long_start(text) {
        Some(level) => read_long_text(text, level).map(|(_, rest)| rest),
        None => Some(split_while(text, |byte| !b"\r\n".contains(byte)).1),
    }
}

fn find_long_start(text: &[u8]) -> Option<usize> {
    let (signs, rest) = split_while(text.strip_prefix(b"[")?, |byte| *byte == b'=');
    rest.starts_with(b"[").then_some(signs.len())
}

fn read_long_text(text: &[u8], level: usize) -> Option<(Word<'_>, &[u8])> {
    let end = [b"]", &*vec![b'='; level], b"]"].concat();
    let text = &text[end.len()..];
    let place = text.windows(end.len()).position(|part| part == end)?;
    Some((Word::Text(&text[..place]), &text[place + end.len()..]))
}

fn read_word(text: &[u8]) -> Option<(Word<'_>, &[u8])> {
    let second = text.get(1).is_some_and(u8::is_ascii_digit);
    match text[0] {
        quote @ (b'\'' | b'"') => read_short_text(&text[1..], quote),
        b'0'..=b'9' => Some((Word::Number, skip_number(text))),
        b'.' if second => Some((Word::Number, skip_number(text))),
        byte if is_in_name(&byte) => {
            let (name, rest) = split_while(text, is_in_name);
            Some((Word::Name(name), rest))
        }
        _ => match find_long_start(text) {
            Some(level) => read_long_text(text, level),
            None => read_sign(text),
        },
    }
}

fn read_short_text(text: &[u8], quote: u8) -> Option<(Word<'_>, &[u8])> {
    let mut place = 0;
    while *text.get(place)? != quote {
        (!b"\r\n".contains(&text[place])).then_some(())?;
        place += 1 + usize::from(text[place] == b'\\');
    }
    Some((Word::Text(&text[..place]), &text[place + 1..]))
}

fn skip_number(text: &[u8]) -> &[u8] {
    let (_, rest) = split_while(text, |byte| byte.is_ascii_digit() || *byte == b'.');
    let has_power = matches!(rest, [b'e' | b'E', b'+' | b'-', ..]);
    split_while(&rest[2 * usize::from(has_power)..], is_in_name).1
}

fn read_sign(text: &[u8]) -> Option<(Word<'_>, &[u8])> {
    let long = LONG_SIGNS.iter().find(|sign| text.starts_with(sign));
    let length = long.map_or(1, |sign| sign.len());
    let is_known = long.is_some() || SHORT_SIGNS.contains(&text[0]);
    let (sign, rest) = text.split_at(length);
    is_known.then_some((Word::Sign(sign), rest))
}
