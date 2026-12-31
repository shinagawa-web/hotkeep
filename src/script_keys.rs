use std::collections::{HashMap, HashSet};
use std::mem;

use crate::commands;
use crate::script_words::{Word, read_words};

const DEEPEST: usize = 100;
const ROUNDS: usize = 20;
const WAYS_AROUND: [&[u8]; 14] = [
    b"_ENV",
    b"_G",
    b"arg",
    b"coroutine",
    b"debug",
    b"dofile",
    b"getfenv",
    b"getmetatable",
    b"goto",
    b"load",
    b"loadstring",
    b"rawset",
    b"setfenv",
    b"setmetatable",
];
const RESERVED: [&[u8]; 21] = [
    b"and",
    b"break",
    b"do",
    b"else",
    b"elseif",
    b"end",
    b"false",
    b"for",
    b"function",
    b"if",
    b"in",
    b"local",
    b"nil",
    b"not",
    b"or",
    b"repeat",
    b"return",
    b"then",
    b"true",
    b"until",
    b"while",
];
const BLOCK_ENDS: [&[u8]; 5] = [b"", b"end", b"else", b"elseif", b"until"];
const SIGNS_BETWEEN: [&[u8]; 13] = [
    b"+", b"-", b"*", b"/", b"%", b"^", b"..", b"==", b"~=", b"<", b"<=", b">", b">=",
];
const ONLY_KEYS: [&[u8]; 12] = [
    b"DEL",
    b"EXISTS",
    b"MGET",
    b"PFMERGE",
    b"SDIFF",
    b"SDIFFSTORE",
    b"SINTER",
    b"SINTERSTORE",
    b"SUNION",
    b"SUNIONSTORE",
    b"TOUCH",
    b"UNLINK",
];
const TWO_KEYS: [&[u8]; 5] = [b"LMOVE", b"RENAME", b"RENAMENX", b"RPOPLPUSH", b"SMOVE"];
const WITHOUT_KEYS: [&[u8]; 3] = [b"ECHO", b"PING", b"TIME"];
const MORE_THAN_THE_KEY: [&[u8]; 2] = [b"CLUSTERSCAN", b"SPUBLISH"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Nothing,
    Key,
    Keys,
    KeyTable,
    EachKey,
    Server,
    Call,
    Register,
    Tables,
    Unpack,
    Each,
    Function(usize),
    Text(usize),
    Other,
}

use Kind::*;

#[derive(Clone, Copy)]
enum Target {
    Local(usize),
    Global,
    KeyTable,
    Part,
}

struct Local<'a> {
    name: &'a [u8],
    place: usize,
    level: usize,
}

struct Reader<'a> {
    words: Vec<Word<'a>>,
    place: usize,
    depth: usize,
    level: usize,
    locals: Vec<Local<'a>>,
    kinds: HashMap<usize, Kind>,
    parameters: HashMap<usize, Vec<usize>>,
    is_library: bool,
    function: Option<&'a [u8]>,
    outer: usize,
    outers: HashMap<usize, usize>,
    used: HashSet<usize>,
    uses_all: bool,
    is_found: bool,
    keeps: bool,
    has_news: bool,
}

pub fn keeps_to_keys(text: &[u8], function: Option<&[u8]>) -> bool {
    read_words(text).is_some_and(|words| {
        let has = |wanted: &[u8]| words.contains(&Word::Name(wanted));
        !WAYS_AROUND.into_iter().any(has) && Reader::new(words, function).read()
    })
}

impl<'a> Reader<'a> {
    fn new(words: Vec<Word<'a>>, function: Option<&'a [u8]>) -> Reader<'a> {
        Reader {
            words,
            place: 0,
            depth: 0,
            level: 0,
            locals: Vec::new(),
            kinds: HashMap::new(),
            parameters: HashMap::new(),
            is_library: function.is_some(),
            function,
            outer: 0,
            outers: HashMap::new(),
            used: HashSet::new(),
            uses_all: function.is_none(),
            is_found: function.is_none(),
            keeps: true,
            has_news: true,
        }
    }

    fn read(&mut self) -> bool {
        for _ in 0..ROUNDS {
            if self.has_news {
                (self.place, self.keeps, self.has_news) = (0, true, false);
                self.read_block();
                self.keeps &= self.place == self.words.len();
            }
        }
        self.keeps && !self.has_news && self.is_found
    }

    fn is_used(&self) -> bool {
        self.uses_all || self.level == 0 || self.used.contains(&self.outer)
    }

    fn stray(&mut self) {
        self.keeps &= !self.is_used();
    }

    fn use_function(&mut self, function: usize) {
        let outer = self.outers.get(&function).copied().unwrap_or(function);
        self.has_news |= self.used.insert(outer);
    }

    fn use_all(&mut self) {
        self.has_news |= !self.uses_all;
        self.uses_all = true;
    }

    fn register(&mut self, name: Kind, function: usize) {
        match name {
            Text(place) if self.words[place].is_plain() => {
                if self
                    .function
                    .is_some_and(|name| self.words[place] == Word::Text(name))
                {
                    self.is_found = true;
                    self.use_function(function);
                }
            }
            _ => {
                self.is_found = true;
                self.use_all();
            }
        }
    }

    fn give_up(&mut self) {
        self.keeps = false;
        self.place = self.words.len();
    }

    fn next(&self) -> &'a [u8] {
        match self.words.get(self.place) {
            Some(Word::Name(word) | Word::Sign(word)) => word,
            Some(Word::Text(_)) => b"'",
            Some(Word::Number) => b"0",
            None => b"",
        }
    }

    fn take(&mut self, wanted: &[u8]) -> bool {
        let is_next = self.next() == wanted;
        self.place += usize::from(is_next);
        is_next
    }

    fn expect(&mut self, wanted: &[u8]) {
        if !self.take(wanted) {
            self.give_up();
        }
    }

    fn read_name(&mut self) -> (&'a [u8], usize) {
        let place = self.place;
        match self.words.get(place) {
            Some(Word::Name(name)) if !RESERVED.contains(name) => {
                self.place += 1;
                (name, place)
            }
            _ => {
                self.give_up();
                (b"", place)
            }
        }
    }

    fn go_deeper(&mut self) {
        self.depth += 1;
        if self.depth > DEEPEST {
            self.give_up();
        }
    }

    fn add_local(&mut self, (name, place): (&'a [u8], usize)) {
        let level = self.level;
        self.locals.push(Local { name, place, level });
    }

    fn release(&mut self, kind: Kind) {
        match kind {
            KeyTable => self.stray(),
            EachKey | Server | Call | Register => self.keeps = false,
            Function(function) => {
                self.use_function(function);
                for place in self.find_parameters(function) {
                    self.give(place, Other);
                }
            }
            _ => {}
        }
    }

    fn release_all(&mut self, kinds: &[Kind]) {
        kinds.iter().for_each(|kind| self.release(*kind));
    }

    fn find_parameters(&self, function: usize) -> Vec<usize> {
        self.parameters.get(&function).cloned().unwrap_or_default()
    }

    fn give(&mut self, place: usize, kind: Kind) {
        let before = self.kinds.get(&place).copied().unwrap_or(Nothing);
        let kind = match kind {
            Keys => Key,
            Text(_) => Other,
            kind => kind,
        };
        let next = match before {
            Nothing => kind,
            before if kind == Nothing || kind == before => before,
            _ => Other,
        };
        self.has_news |= next != before;
        self.kinds.insert(place, next);
        if next == Other && before != Other {
            self.release(before);
        }
        if next == Other || matches!(kind, EachKey | Register) {
            self.release(kind);
        }
    }

    fn give_all(&mut self, kinds: &[Kind], places: &[usize]) {
        let rest = match kinds.last() {
            Some(Keys) => Key,
            Some(Other) => Other,
            _ => Nothing,
        };
        for (number, place) in places.iter().enumerate() {
            self.give(*place, kinds.get(number).copied().unwrap_or(rest));
        }
        self.release_all(kinds.get(places.len()..).unwrap_or_default());
    }

    fn read_inner_block(&mut self) {
        let count = self.locals.len();
        self.read_block();
        self.locals.truncate(count);
    }

    fn read_block(&mut self) {
        self.go_deeper();
        while !BLOCK_ENDS.contains(&self.next()) {
            self.read_statement();
        }
        self.depth -= 1;
    }

    fn read_statement(&mut self) {
        let place = self.place;
        self.place += 1;
        match self.words[place] {
            Word::Name(b"local") => self.read_local(),
            Word::Name(b"if") => self.read_if(),
            Word::Name(b"while") => {
                self.read_released();
                self.read_loop();
            }
            Word::Name(b"do") => {
                self.read_inner_block();
                self.expect(b"end");
            }
            Word::Name(b"for") => self.read_for(),
            Word::Name(b"repeat") => self.read_repeat(),
            Word::Name(b"function") => self.read_named_function(place),
            Word::Name(b"return") => self.read_return(),
            Word::Name(b"break") | Word::Sign(b";") => {}
            _ => {
                self.place = place;
                self.read_assignment();
            }
        }
    }

    fn read_released(&mut self) {
        let kind = self.read_value();
        self.release(kind);
    }

    fn read_loop(&mut self) {
        self.expect(b"do");
        self.read_inner_block();
        self.expect(b"end");
    }

    fn read_if(&mut self) {
        self.read_released();
        self.expect(b"then");
        self.read_inner_block();
        while self.take(b"elseif") {
            self.read_released();
            self.expect(b"then");
            self.read_inner_block();
        }
        if self.take(b"else") {
            self.read_inner_block();
        }
        self.expect(b"end");
    }

    fn read_repeat(&mut self) {
        let count = self.locals.len();
        self.read_block();
        self.expect(b"until");
        self.read_released();
        self.locals.truncate(count);
    }

    fn read_return(&mut self) {
        if !BLOCK_ENDS.contains(&self.next()) && self.next() != b";" {
            let kinds = self.read_values();
            self.release_all(&kinds);
        }
    }

    fn read_names(&mut self) -> Vec<(&'a [u8], usize)> {
        let mut names = vec![self.read_name()];
        while self.take(b",") {
            names.push(self.read_name());
        }
        names
    }

    fn read_local(&mut self) {
        let place = self.place;
        if self.take(b"function") {
            let name = self.read_name();
            self.add_local(name);
            self.give(name.1, Function(place));
            self.read_function(place);
            return;
        }
        let names = self.read_names();
        let mut kinds = Vec::new();
        if self.take(b"=") {
            kinds = self.read_values();
        }
        self.add_locals(names, &kinds);
    }

    fn add_locals(&mut self, names: Vec<(&'a [u8], usize)>, kinds: &[Kind]) {
        let places: Vec<_> = names.iter().map(|(_, place)| *place).collect();
        self.give_all(kinds, &places);
        names.into_iter().for_each(|name| self.add_local(name));
    }

    fn read_for(&mut self) {
        let names = self.read_names();
        let count = self.locals.len();
        let is_count = self.take(b"=");
        if !is_count {
            self.expect(b"in");
        }
        let kinds = self.read_values();
        if kinds == [EachKey] && !is_count {
            self.add_locals(names, &[Other, Key]);
        } else {
            self.release_all(&kinds);
            self.add_locals(names, &[Other]);
        }
        self.read_loop();
        self.locals.truncate(count);
    }

    fn read_named_function(&mut self, place: usize) {
        let (mut kind, mut target) = self.read_variable();
        while self.take(b".") {
            self.read_name();
            self.release(kind);
            (kind, target) = (Other, Target::Part);
        }
        self.assign(target, Function(place));
        self.read_function(place);
    }

    fn read_function(&mut self, function: usize) {
        self.expect(b"(");
        let count = self.locals.len();
        if self.level == 0 {
            self.outer = function;
        }
        self.outers.insert(function, self.outer);
        self.level += 1;
        let mut places = Vec::new();
        while !self.take(b")") && !self.next().is_empty() {
            if !self.take(b"...") {
                let name = self.read_name();
                self.add_local(name);
                places.push(name.1);
            }
            if self.next() != b")" {
                self.expect(b",");
            }
        }
        self.parameters.insert(function, places);
        self.read_block();
        self.expect(b"end");
        self.level -= 1;
        self.locals.truncate(count);
    }

    fn read_assignment(&mut self) {
        let (kind, target) = self.read_variable_or_call();
        self.release(kind_of_part(kind, target));
        let mut targets = vec![target];
        while self.take(b",") {
            let (kind, target) = self.read_variable_or_call();
            self.release(kind_of_part(kind, target));
            targets.push(target);
        }
        if targets.len() > 1 || self.next() == b"=" {
            self.expect(b"=");
            let kinds = self.read_values();
            self.assign_all(&targets, &kinds);
        }
    }

    fn assign_all(&mut self, targets: &[Target], kinds: &[Kind]) {
        let rest = match kinds.last() {
            Some(Keys) => Key,
            _ => Other,
        };
        for (number, target) in targets.iter().enumerate() {
            self.assign(*target, kinds.get(number).copied().unwrap_or(rest));
        }
        self.release_all(kinds.get(targets.len()..).unwrap_or_default());
    }

    fn assign(&mut self, target: Target, kind: Kind) {
        match target {
            Target::Local(place) => self.give(place, kind),
            Target::Global => self.keeps = false,
            Target::KeyTable => self.stray(),
            Target::Part => self.release(kind),
        }
    }

    fn read_values(&mut self) -> Vec<Kind> {
        let mut kinds = vec![self.read_value()];
        while self.take(b",") {
            kinds.push(self.read_value());
        }
        kinds
    }

    fn read_value(&mut self) -> Kind {
        self.go_deeper();
        let mut kind = self.read_all_of();
        while self.take(b"or") {
            let other = self.read_all_of();
            let is_same = first_of(kind) == first_of(other);
            self.release_all(&[kind, other][usize::from(is_same)..]);
            kind = [Other, first_of(kind)][usize::from(is_same)];
        }
        self.depth -= 1;
        kind
    }

    fn read_all_of(&mut self) -> Kind {
        let mut kind = self.read_sum();
        while self.take(b"and") {
            self.release(kind);
            kind = first_of(self.read_sum());
        }
        kind
    }

    fn read_sum(&mut self) -> Kind {
        let mut kind = self.read_part();
        while SIGNS_BETWEEN.contains(&self.next()) {
            self.place += 1;
            let other = self.read_part();
            self.release_all(&[kind, other]);
            kind = Other;
        }
        kind
    }

    fn read_part(&mut self) -> Kind {
        let start = self.place;
        while [&b"not"[..], b"-", b"#"].contains(&self.next()) {
            self.place += 1;
        }
        let has_sign = self.place > start;
        let kind = self.read_simple();
        [kind, Other][usize::from(has_sign)]
    }

    fn read_simple(&mut self) -> Kind {
        let place = self.place;
        self.place += 1;
        match self.words.get(place) {
            Some(Word::Text(_)) => Text(place),
            Some(Word::Number | Word::Name(b"true") | Word::Sign(b"...")) => Other,
            Some(Word::Name(b"nil" | b"false")) => Nothing,
            Some(Word::Name(b"function")) => {
                self.read_function(place);
                Function(place)
            }
            Some(Word::Sign(b"{")) => {
                let fields = self.read_table();
                self.release_all(&fields);
                Other
            }
            _ => {
                self.place = place;
                self.read_variable_or_call().0
            }
        }
    }

    fn read_table(&mut self) -> [Kind; 2] {
        let mut fields = [Nothing; 2];
        while !self.take(b"}") && !self.next().is_empty() {
            let name = self.next();
            let has_name = self.words.get(self.place + 1) == Some(&Word::Sign(b"="));
            if has_name {
                self.read_name();
                self.expect(b"=");
            } else if self.take(b"[") {
                self.read_released();
                self.expect(b"]");
                self.expect(b"=");
            }
            let kind = self.read_value();
            let names = [&b"function_name"[..], b"callback"];
            let mut known = names.iter().zip(&mut fields);
            let field = known.find(|(known, _)| has_name && **known == name);
            let left = field.map_or(kind, |(_, field)| mem::replace(field, kind));
            self.release(left);
            if self.next() != b"}" && !self.take(b";") {
                self.expect(b",");
            }
        }
        fields
    }

    fn read_variable(&mut self) -> (Kind, Target) {
        let (name, _) = self.read_name();
        let mut locals = self.locals.iter().rev();
        let Some(local) = locals.find(|local| local.name == name) else {
            return (find_global(name), Target::Global);
        };
        let is_kept = self.is_library && local.level < self.level;
        let place = local.place;
        let kind = self.kinds.get(&place).copied().unwrap_or(Nothing);
        if let Function(function) = kind
            && self.level > 0
            && self.is_used()
        {
            self.use_function(function);
        }
        if is_kept && matches!(kind, Key | KeyTable) {
            self.release(kind);
            return (Other, Target::Local(place));
        }
        (kind, Target::Local(place))
    }

    fn read_variable_or_call(&mut self) -> (Kind, Target) {
        let (mut kind, mut target) = if self.take(b"(") {
            let kind = self.read_value();
            self.expect(b")");
            (first_of(kind), Target::Part)
        } else {
            self.read_variable()
        };
        loop {
            let is_key_table = kind == KeyTable;
            kind = match self.next() {
                b"." => {
                    self.place += 1;
                    let (name, _) = self.read_name();
                    find_field(kind, name)
                }
                b"[" => {
                    self.place += 1;
                    self.read_released();
                    self.expect(b"]");
                    self.find_element(kind)
                }
                b":" => {
                    self.place += 1;
                    self.read_name();
                    self.release(kind);
                    self.read_call(Other)
                }
                b"(" | b"{" | b"'" => self.read_call(kind),
                _ => return (kind, target),
            };
            target = [Target::Part, Target::KeyTable][usize::from(is_key_table)];
        }
    }

    fn find_element(&mut self, kind: Kind) -> Kind {
        if kind == KeyTable {
            return Key;
        }
        self.release(kind);
        Other
    }

    fn read_call(&mut self, kind: Kind) -> Kind {
        let kinds = self.read_arguments(kind);
        match (kind, &*kinds) {
            (Call, kinds) => {
                if !self.names_keys(kinds) {
                    self.stray();
                }
                self.release_all(kinds);
            }
            (Function(function), kinds) => {
                let places = self.find_parameters(function);
                self.pass_all(kinds, &places);
            }
            (Register, [name, Function(function)]) => {
                self.register(*name, *function);
                let places = self.find_parameters(*function);
                self.give_all(&[KeyTable, Other], &places);
            }
            (Unpack, [KeyTable, rest @ ..]) => {
                self.release_all(rest);
                return Keys;
            }
            (Each, [KeyTable]) => return EachKey,
            (Register, kinds) => {
                self.register(Other, 0);
                self.release_all(kinds);
            }
            (_, kinds) => self.release_all(kinds),
        }
        Other
    }

    fn pass_all(&mut self, kinds: &[Kind], places: &[usize]) {
        let is_used = self.is_used();
        let kinds = kinds.iter().map(|kind| match kind {
            Other | Text(_) if !is_used => Keys,
            kind => *kind,
        });
        self.give_all(&kinds.collect::<Vec<_>>(), places);
    }

    fn read_arguments(&mut self, kind: Kind) -> Vec<Kind> {
        let has_brackets = self.take(b"(");
        if has_brackets && self.take(b")") {
            return Vec::new();
        }
        if kind == Register && self.take(b"{") {
            let fields = self.read_table();
            if has_brackets {
                self.expect(b")");
            }
            return fields.into();
        }
        if !has_brackets {
            return vec![self.read_simple()];
        }
        let kinds = self.read_values();
        self.expect(b")");
        kinds
    }

    fn names_keys(&self, kinds: &[Kind]) -> bool {
        if let [Text(place), rest @ ..] = kinds
            && let Word::Text(name) = &self.words[*place]
        {
            let name = name.to_ascii_uppercase();
            let name = &*name;
            let is_key = |kind: &Kind| matches!(kind, Key | Keys | Nothing);
            let has_one_key = commands::has_one_key(name) && !MORE_THAN_THE_KEY.contains(&name);
            WITHOUT_KEYS.contains(&name)
                || has_one_key && rest.first().is_some_and(is_key)
                || TWO_KEYS.contains(&name) && rest.len() > 1 && rest[..2].iter().all(is_key)
                || ONLY_KEYS.contains(&name) && rest.iter().all(is_key)
        } else {
            false
        }
    }
}

fn first_of(kind: Kind) -> Kind {
    [kind, Key][usize::from(kind == Keys)]
}

fn kind_of_part(kind: Kind, target: Target) -> Kind {
    match target {
        Target::Part => kind,
        _ => Nothing,
    }
}

fn find_global(name: &[u8]) -> Kind {
    match name {
        b"KEYS" => KeyTable,
        b"redis" | b"server" => Server,
        b"table" => Tables,
        b"unpack" => Unpack,
        b"ipairs" | b"pairs" => Each,
        _ => Other,
    }
}

fn find_field(kind: Kind, name: &[u8]) -> Kind {
    match (kind, name) {
        (Server, b"call" | b"pcall") => Call,
        (Server, b"register_function") => Register,
        (Tables, b"unpack") => Unpack,
        _ => Other,
    }
}
