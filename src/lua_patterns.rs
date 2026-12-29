const CAPTURES: usize = 32;
const DEPTH: usize = 200;
const STEPS: usize = 1 << 16;
const SPECIAL: &[u8] = b"^$*+?.([%-";
const BAD_CAPTURE: &str = "invalid capture index";

type Outcome<T> = Result<T, &'static str>;

#[derive(Clone, Copy)]
enum Capture {
    Open(usize),
    Place(usize),
    Text(usize, usize),
}

#[derive(Debug, PartialEq)]
pub enum Part<'a> {
    Place(usize),
    Text(&'a [u8]),
}

pub struct Search<'a> {
    pub text: &'a [u8],
    pub pattern: &'a [u8],
    pub check: fn() -> Outcome<()>,
    captures: Vec<Capture>,
    steps: usize,
}

fn is_in_class(byte: u8, class: u8) -> bool {
    let found = match class.to_ascii_lowercase() {
        b'a' => byte.is_ascii_alphabetic(),
        b'c' => byte.is_ascii_control(),
        b'd' => byte.is_ascii_digit(),
        b'l' => byte.is_ascii_lowercase(),
        b'p' => byte.is_ascii_punctuation(),
        b's' => matches!(byte, 9..=13 | b' '),
        b'u' => byte.is_ascii_uppercase(),
        b'w' => byte.is_ascii_alphanumeric(),
        b'x' => byte.is_ascii_hexdigit(),
        b'z' => byte == 0,
        _ => return byte == class,
    };
    found != class.is_ascii_uppercase()
}

fn is_in_set(byte: u8, set: &[u8]) -> bool {
    let mut rest = &set[1..set.len() - 1];
    let is_reversed = rest.first() == Some(&b'^');
    rest = &rest[usize::from(is_reversed)..];
    while let [first, after @ ..] = rest {
        let (found, next) = match (first, after) {
            (b'%', [class, next @ ..]) => (is_in_class(byte, *class), next),
            (_, [b'-', last, next @ ..]) => ((*first..=*last).contains(&byte), next),
            _ => (byte == *first, after),
        };
        if found {
            return !is_reversed;
        }
        rest = next;
    }
    is_reversed
}

fn is_in_item(byte: u8, item: &[u8]) -> bool {
    match item {
        [b'.'] => true,
        [b'%', class] => is_in_class(byte, *class),
        [b'[', _, ..] => is_in_set(byte, item),
        _ => item == [byte],
    }
}

impl<'a> Search<'a> {
    pub fn new(text: &'a [u8], pattern: &'a [u8], check: fn() -> Outcome<()>) -> Search<'a> {
        Search {
            text,
            pattern,
            check,
            captures: Vec::new(),
            steps: 0,
        }
    }

    pub fn cut_pattern(&mut self) {
        let end = self.pattern.iter().position(|byte| *byte == 0);
        self.pattern = &self.pattern[..end.unwrap_or(self.pattern.len())];
    }

    pub fn is_plain(&self) -> bool {
        let mut bytes = self.pattern.iter().take_while(|byte| **byte != 0);
        !bytes.any(|byte| SPECIAL.contains(byte))
    }

    pub fn find_plain(&mut self, from: usize) -> Outcome<Option<(usize, usize)>> {
        for start in from..=self.text.len() {
            self.count(1 + self.pattern.len() / 16)?;
            if self.text[start..].starts_with(self.pattern) {
                return Ok(Some((start, start + self.pattern.len())));
            }
        }
        Ok(None)
    }

    pub fn find(&mut self, from: usize, only_there: bool) -> Outcome<Option<(usize, usize)>> {
        let last = if only_there { from } else { self.text.len() };
        for start in from..=last {
            self.captures.clear();
            if let Some(end) = self.go_on(start, 0, 0)? {
                return Ok(Some((start, end)));
            }
        }
        Ok(None)
    }

    pub fn parts(&self) -> Outcome<Vec<Part<'a>>> {
        let text = self.text;
        let parts = self.captures.iter().map(|capture| match *capture {
            Capture::Open(_) => Err("unfinished capture"),
            Capture::Place(start) => Ok(Part::Place(start + 1)),
            Capture::Text(start, end) => Ok(Part::Text(&text[start..end])),
        });
        parts.collect()
    }

    fn count(&mut self, steps: usize) -> Outcome<()> {
        self.steps += steps;
        if self.steps < STEPS {
            return Ok(());
        }
        self.steps = 0;
        (self.check)()
    }

    fn find_item_end(&mut self, place: usize) -> Outcome<usize> {
        let rest = &self.pattern[place..];
        let length = match rest {
            [b'%'] => return Err("malformed pattern (ends with '%')"),
            [b'%', ..] => 2,
            [b'[', ..] => {
                let mut end = 1 + usize::from(rest.get(1) == Some(&b'^'));
                loop {
                    end += match rest.get(end) {
                        None => return Err("malformed pattern (missing ']')"),
                        Some(b'%') if end + 1 < rest.len() => 2,
                        _ => 1,
                    };
                    if rest.get(end) == Some(&b']') {
                        break end + 1;
                    }
                }
            }
            _ => 1,
        };
        self.count(length / 8)?;
        Ok(place + length)
    }

    fn fits(&mut self, at: usize, item: &[u8]) -> Outcome<bool> {
        self.count(1 + item.len() / 4)?;
        Ok(self
            .text
            .get(at)
            .is_some_and(|byte| is_in_item(*byte, item)))
    }

    fn go_on(&mut self, mut at: usize, mut place: usize, depth: usize) -> Outcome<Option<usize>> {
        (depth < DEPTH).then_some(()).ok_or("pattern too complex")?;
        let depth = depth + 1;
        loop {
            self.count(1)?;
            match &self.pattern[place..] {
                [] => return Ok(Some(at)),
                [b'$'] => return Ok((at == self.text.len()).then_some(at)),
                [b'(', b')', ..] => {
                    return self.start_capture(Capture::Place(at), at, place + 2, depth);
                }
                [b'(', ..] => return self.start_capture(Capture::Open(at), at, place + 1, depth),
                [b')', ..] => return self.end_capture(at, place + 1, depth),
                [b'%', b'b', ends @ ..] => {
                    let [first, last, ..] = *ends else {
                        return Err("unbalanced pattern");
                    };
                    let Some(end) = self.find_balanced(at, first, last)? else {
                        return Ok(None);
                    };
                    (at, place) = (end, place + 4);
                }
                [b'%', b'f', set @ ..] => {
                    if set.first() != Some(&b'[') {
                        return Err("missing '[' after '%f' in pattern");
                    }
                    let end = self.find_item_end(place + 2)?;
                    let set = &self.pattern[place + 2..end];
                    let before = at.checked_sub(1).map_or(0, |before| self.text[before]);
                    let next = self.text.get(at).copied().unwrap_or(0);
                    if is_in_set(before, set) || !is_in_set(next, set) {
                        return Ok(None);
                    }
                    place = end;
                }
                [b'%', digit @ b'0'..=b'9', ..] => {
                    let number = usize::from(digit - b'0').checked_sub(1);
                    let capture = number.and_then(|number| self.captures.get(number));
                    let Some(Capture::Text(start, end)) = capture else {
                        return Err(BAD_CAPTURE);
                    };
                    let (start, end) = (*start, *end);
                    self.count((end - start) / 16)?;
                    if !self.text[at..].starts_with(&self.text[start..end]) {
                        return Ok(None);
                    }
                    (at, place) = (at + end - start, place + 2);
                }
                _ => {
                    let end = self.find_item_end(place)?;
                    let item = &self.pattern[place..end];
                    match self.pattern.get(end) {
                        Some(b'*') => return self.take_most(at, item, 0, end + 1, depth),
                        Some(b'+') => return self.take_most(at, item, 1, end + 1, depth),
                        Some(b'-') => return self.take_least(at, item, end + 1, depth),
                        Some(b'?') => {
                            if self.fits(at, item)?
                                && let Some(found) = self.go_on(at + 1, end + 1, depth)?
                            {
                                return Ok(Some(found));
                            }
                            place = end + 1;
                        }
                        _ if self.fits(at, item)? => (at, place) = (at + 1, end),
                        _ => return Ok(None),
                    }
                }
            }
        }
    }

    fn take_most(
        &mut self,
        at: usize,
        item: &[u8],
        least: usize,
        place: usize,
        depth: usize,
    ) -> Outcome<Option<usize>> {
        let mut end = at;
        while self.fits(end, item)? {
            end += 1;
        }
        for end in (at + least..=end).rev() {
            if let Some(found) = self.go_on(end, place, depth)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    fn take_least(
        &mut self,
        mut at: usize,
        item: &[u8],
        place: usize,
        depth: usize,
    ) -> Outcome<Option<usize>> {
        let rest = &self.text[at.min(self.text.len())..];
        let needed = match &self.pattern[place..] {
            [byte, after @ ..]
                if !SPECIAL.contains(byte)
                    && *byte != b')'
                    && !matches!(after, [b'*' | b'+' | b'-' | b'?', ..]) =>
            {
                Some(byte)
            }
            _ => None,
        };
        let is_possible = needed.is_none_or(|byte| rest.contains(byte));
        self.count(rest.len() / 16)?;
        if !is_possible {
            return Ok(None);
        }
        loop {
            if let Some(found) = self.go_on(at, place, depth)? {
                return Ok(Some(found));
            }
            if !self.fits(at, item)? {
                return Ok(None);
            }
            at += 1;
        }
    }

    fn find_balanced(&mut self, at: usize, first: u8, last: u8) -> Outcome<Option<usize>> {
        if self.text.get(at) != Some(&first) {
            return Ok(None);
        }
        let mut open = 1;
        for place in at + 1..self.text.len() {
            self.count(1)?;
            let byte = self.text[place];
            if byte == last {
                open -= 1;
                if open == 0 {
                    return Ok(Some(place + 1));
                }
            } else if byte == first {
                open += 1;
            }
        }
        Ok(None)
    }

    fn start_capture(
        &mut self,
        capture: Capture,
        at: usize,
        place: usize,
        depth: usize,
    ) -> Outcome<Option<usize>> {
        if self.captures.len() == CAPTURES {
            return Err("too many captures");
        }
        self.captures.push(capture);
        let found = self.go_on(at, place, depth)?;
        if found.is_none() {
            self.captures.pop();
        }
        Ok(found)
    }

    fn end_capture(&mut self, at: usize, place: usize, depth: usize) -> Outcome<Option<usize>> {
        let mut captures = self.captures.iter().enumerate().rev();
        let open = captures.find_map(|(number, capture)| match capture {
            Capture::Open(start) => Some((number, *start)),
            _ => None,
        });
        let (number, start) = open.ok_or("invalid pattern capture")?;
        self.captures[number] = Capture::Text(start, at);
        let found = self.go_on(at, place, depth)?;
        if found.is_none() {
            self.captures[number] = Capture::Open(start);
        }
        Ok(found)
    }
}
