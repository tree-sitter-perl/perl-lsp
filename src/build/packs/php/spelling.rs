//! PHP's type spellings, as a declaration writes them and as a docblock
//! does (PHPStan's grammar, which holds PHP's own).

use super::doc::vocabulary;
use crate::build::query_extract::{Choice, DocNames, RelativeClass, Subject, WrittenType};
use crate::model::witnesses::StatedType;
use crate::model::file_analysis::CallableForm;

/// A declared type (`int`, `?Foo`, `(A&B)|null`, `static|false`), read whole
/// or not at all: one it can't read types nothing.
pub(super) fn declared(text: &str) -> Option<WrittenType> {
    let mut spelling = Spelling { rest: text, names: None, depth: 0, read_as: ReadAs::Whole, classes: Vec::new(), of_number: false };
    let read = spelling.union();
    spelling.space();
    spelling.rest.is_empty().then_some(read).flatten()
}

/// The type a docblock's text starts with, under the `names` in force there,
/// and the text after it. Each class it spells joins `classes`.
pub(super) fn documented<'s>(text: &'s str, names: &DocNames, classes: &mut Vec<&'s str>) -> (Option<WrittenType>, &'s str) {
    let mut spelling = Spelling { rest: text, names: Some(names), depth: 0, read_as: ReadAs::Whole, classes: Vec::new(), of_number: false };
    let read = spelling.union();
    classes.append(&mut spelling.classes);
    // A bracket or an operator left over is a spelling this can't read, so
    // what came before it is only a piece of a type.
    let whole = !spelling.rest.starts_with(['<', '>', '{', '}', '(', ')', '[', ']', '|', '=', '\'', '"']);
    (read.filter(|_| whole), spelling.rest)
}

/// How deep a type may nest and still be read.
pub(super) const DEEPEST: u8 = 64;

/// How the type a spelling is read as stands to the values it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ReadAs {
    /// All of them and no other.
    Whole,
    /// All of them and more: `'on'` is read as any string.
    Wider,
    /// Not all of them: a string can be `callable` too.
    Other,
}

/// What is left of a type's spelling, read from its start. A reader moves
/// past what it reads even where the part means nothing to us, so what
/// follows is still read as what it is.
struct Spelling<'s, 'n> {
    rest: &'s str,
    /// The names a docblock's types are read under; none in a declaration,
    /// which has only PHP's own spellings.
    names: Option<&'n DocNames>,
    depth: u8,
    /// How what was read stands to its spelling.
    read_as: ReadAs,
    /// The class names passed so far, as written.
    classes: Vec<&'s str>,
    /// In the arguments of a number (`int<0, max>`,
    /// `int-mask-of<SORT_ASC|SORT_DESC>`), whose words are bounds and
    /// constants.
    of_number: bool,
}

/// What a name heads.
enum Head<'s> {
    Array,
    /// An array, or an object `foreach` walks.
    Iterable,
    List,
    Callable,
    /// The name of a class (`class-string<T>`).
    ClassName,
    Class(&'s str),
    /// This, whatever is written between brackets after it.
    Is(Option<WrittenType>),
}

fn unknown() -> WrittenType {
    WrittenType::Says(StatedType::unknown())
}

impl<'s> Spelling<'s, '_> {
    /// Past white space, and the `*` a docblock's line opens with.
    fn space(&mut self) {
        loop {
            let rest = self.rest.trim_start();
            let line = self.rest[..self.rest.len() - rest.len()].contains('\n');
            self.rest = rest;
            match rest.strip_prefix('*').filter(|r| line && self.names.is_some() && !r.starts_with('/')) {
                Some(past) => self.rest = past,
                None => return,
            }
        }
    }

    /// `token`, right here.
    fn next(&mut self, token: &str) -> bool {
        let Some(rest) = self.rest.strip_prefix(token) else { return false };
        self.rest = rest;
        true
    }

    /// `token`, past any space; with none there, nothing is read.
    fn eat(&mut self, token: &str) -> bool {
        let at = self.rest;
        self.space();
        let ate = self.next(token);
        if !ate {
            self.rest = at;
        }
        ate
    }

    fn word(&mut self) -> &'s str {
        let mut end = 0;
        for (i, c) in self.rest.char_indices() {
            // A docblock's own names are hyphenated (`class-string`).
            let hyphen = c == '-' && self.names.is_some() && self.rest[i + 1..].starts_with(char::is_alphabetic);
            if !(c.is_alphanumeric() || c == '_' || c == '\\' || (hyphen && i > 0)) {
                break;
            }
            end = i + c.len_utf8();
        }
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word
    }

    /// `A|B`.
    fn union(&mut self) -> Option<WrittenType> {
        let mut arms = vec![self.intersection()];
        while self.eat("|") {
            arms.push(self.intersection());
        }
        WrittenType::any_of(arms)
    }

    /// `A&B`, which an object is all of. The `&` of a `&$x` after the type
    /// is the parameter's.
    fn intersection(&mut self) -> Option<WrittenType> {
        let mut parts = vec![self.postfixed()];
        loop {
            let at = self.rest;
            if !self.eat("&") {
                break;
            }
            self.space();
            if self.rest.starts_with(['$', '.']) && !self.rest.starts_with("$this") {
                self.rest = at;
                break;
            }
            parts.push(self.postfixed());
        }
        WrittenType::all_of(parts)
    }

    /// `T[]`, an array of them, and `T['key']`, which nothing reads.
    fn postfixed(&mut self) -> Option<WrittenType> {
        self.space();
        if self.next("?") {
            let null = WrittenType::Says(StatedType::null());
            return WrittenType::any_of(vec![self.postfixed(), Some(null)]);
        }
        if self.depth == DEEPEST {
            return None;
        }
        self.depth += 1;
        let mut read = self.single();
        self.depth -= 1;
        while self.names.is_some() && self.next("[") {
            read = match self.eat("]") {
                true => Some(WrittenType::map(array_key(), read.unwrap_or_else(unknown))),
                false => {
                    self.union();
                    self.eat("]");
                    None
                }
            };
        }
        read
    }

    /// `(T)`, a name, a literal, or a docblock's `$x is T ? A : B`.
    fn single(&mut self) -> Option<WrittenType> {
        if self.next("(") {
            let inner = match self.subject() {
                Some(of) => self.conditional(of),
                None => self.union(),
            };
            return self.eat(")").then_some(inner).flatten();
        }
        if self.names.is_some() {
            if self.next("$") {
                return (self.word() == "this").then_some(WrittenType::relative(RelativeClass::Called));
            }
            if let Some(quote) = self.rest.chars().next().filter(|c| matches!(c, '\'' | '"')) {
                let (_, past) = self.rest[1..].split_once(quote)?;
                self.rest = past;
                self.read_as = self.read_as.max(ReadAs::Wider);
                return Some(WrittenType::Says(StatedType::string()));
            }
            if self.rest.trim_start_matches(['-', '+']).starts_with(|c: char| c.is_ascii_digit()) {
                self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.' | '_'));
                self.read_as = self.read_as.max(ReadAs::Wider);
                return Some(WrittenType::Says(StatedType::number()));
            }
            if self.next("*") {
                return None;
            }
        }
        let word = self.word();
        self.read_as = self.read_as.max(read_as(word, self.names));
        let head = head(word, self.names);
        if matches!(head, Head::Class(c) if c == word) && !self.of_number {
            self.classes.push(word);
        }
        self.headed(head)
    }

    /// The `$x is` or `T is` a conditional opens with; with none there,
    /// nothing is read.
    fn subject(&mut self) -> Option<Subject> {
        let names = self.names?;
        let at = self.rest;
        self.space();
        let of = match self.next("$") {
            true => Some(Subject::Given(self.word().to_string())),
            false => {
                let word = self.word();
                if word == "func_num_args" && self.next("()") && self.eat("is ") {
                    return Some(Subject::Passes(0));
                }
                let named = names.0.get(word).and_then(|t| t.as_ref()?.parameter_name());
                named.map(|n| Subject::Picked(n.to_string()))
            }
        };
        let of = of.filter(|_| self.eat("is "));
        if of.is_none() {
            self.rest = at;
        }
        of
    }

    /// The test and the two branches after `of`.
    fn conditional(&mut self, mut of: Subject) -> Option<WrittenType> {
        let not = self.eat("not ");
        if let Subject::Passes(n) = &mut of {
            self.space();
            *n = self.word().parse().ok()?;
            return self.branches(of, None, false, not);
        }
        let around = std::mem::replace(&mut self.read_as, ReadAs::Whole);
        let is = self.union();
        let read_as = std::mem::replace(&mut self.read_as, around);
        let (is, whole) = (is.filter(|_| read_as != ReadAs::Other), read_as == ReadAs::Whole);
        self.branches(of, is, whole, not)
    }

    fn branches(&mut self, of: Subject, is: Option<WrittenType>, whole: bool, not: bool) -> Option<WrittenType> {
        let mut branch = |token| self.eat(token).then(|| self.union()).flatten();
        let (then, otherwise) = (branch("?"), branch(":"));
        let (then, otherwise) = if not { (otherwise, then) } else { (then, otherwise) };
        Some(WrittenType::choice(Choice { of, is, whole, then, otherwise }))
    }

    /// What `head` is with what is written right after it: type arguments, a
    /// shape's keys, a signature, the constant of a class.
    fn headed(&mut self, head: Head<'s>) -> Option<WrittenType> {
        let docblock = self.names.is_some();
        if docblock && self.next("::") {
            if let (Head::Class(c), true) = (&head, self.of_number) {
                self.classes.push(c);
            }
            self.rest = self.rest.trim_start_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '*'));
            return None;
        }
        let mut args = match docblock && self.next("<") {
            true => {
                let of_number = matches!(&head, Head::Is(Some(WrittenType::Says(t))) if *t == StatedType::number());
                let around = std::mem::replace(&mut self.of_number, of_number);
                let args = self.arguments();
                self.of_number = around;
                args?
            }
            false => Vec::new(),
        };
        let shape = match docblock && self.next("{") {
            true => Some(self.shape()?),
            false => None,
        };
        let is_closure = matches!(head, Head::Class(c) if c.trim_start_matches('\\').eq_ignore_ascii_case("closure"));
        if docblock && (is_closure || matches!(head, Head::Callable)) && self.next("(") {
            let on = match head {
                Head::Class(c) => Some(c.to_string()),
                _ => None,
            };
            return self.signature(on);
        }
        match head {
            Head::Is(Some(t)) if t.is_relative() && !args.is_empty() => Some(WrittenType::generic(t, args)),
            Head::Is(t) => t,
            Head::Callable => Some(WrittenType::Says(StatedType::callable(None))),
            Head::ClassName => Some(WrittenType::class_name(args.pop())),
            Head::Array | Head::List if shape.is_some() => shape,
            Head::List => Some(match args.pop() {
                Some(value) => WrittenType::list(value),
                None => WrittenType::Says(StatedType::any_list()),
            }),
            Head::Array => array(args),
            // Either half may be what a caller passed.
            Head::Iterable => {
                let object = match args.is_empty() {
                    true => WrittenType::Says(StatedType::class(TRAVERSABLE)),
                    false => WrittenType::generic(WrittenType::Says(StatedType::class(TRAVERSABLE)), args.clone()),
                };
                WrittenType::any_of(vec![array(args), Some(object)])
            }
            Head::Class(c) if args.is_empty() => Some(WrittenType::Says(StatedType::class(c))),
            Head::Class(c) => Some(WrittenType::generic(WrittenType::Says(StatedType::class(c)), args)),
        }
    }

    /// `K, V>`. One nothing reads is any value.
    fn arguments(&mut self) -> Option<Vec<WrittenType>> {
        let mut args = Vec::new();
        loop {
            // `Box<covariant Dog>`: how it may be used, of which nothing is
            // read.
            let _ = self.eat("covariant ") || self.eat("contravariant ");
            args.push(self.union().unwrap_or_else(unknown));
            let more = self.eat(",");
            if self.eat(">") {
                return Some(args);
            }
            if !more {
                return None;
            }
        }
    }

    /// `name: string, age?: int, ...<K, V>}`: the keys it has, or `User, int}`,
    /// the values in order.
    fn shape(&mut self) -> Option<WrittenType> {
        let mut keys: Vec<(String, bool, WrittenType)> = Vec::new();
        let mut places = Vec::new();
        let mut rest = None;
        while !self.eat("}") {
            if self.eat("...") {
                let mut says = match self.next("<") {
                    true => self.arguments()?,
                    false => Vec::new(),
                };
                let value = says.pop().unwrap_or_else(unknown);
                rest = Some((says.pop().unwrap_or_else(unknown), value));
            } else {
                let key = self.key();
                let value = self.union().unwrap_or_else(unknown);
                match key {
                    Some((key, optional)) => keys.push((key, optional, value)),
                    None => places.push(value),
                }
            }
            if !self.eat(",") && !self.rest.trim_start().starts_with(['}', '*']) {
                return None;
            }
        }
        Some(match keys.is_empty() && rest.is_none() {
            true => WrittenType::tuple(places),
            false => {
                let places = places.into_iter().enumerate().map(|(i, v)| (i.to_string(), false, v));
                WrittenType::shape(keys.into_iter().chain(places).collect(), rest)
            }
        })
    }

    /// `name:`, `'the name':`, `name?:`; with no key there, nothing is read.
    fn key(&mut self) -> Option<(String, bool)> {
        let at = self.rest;
        self.space();
        let quote = self.rest.chars().next().filter(|c| matches!(c, '\'' | '"'));
        let key = match quote.and_then(|q| self.rest[1..].split_once(q)) {
            Some((key, past)) => {
                self.rest = past;
                key
            }
            None => self.word(),
        };
        let optional = self.next("?");
        if key.is_empty() || !self.eat(":") || self.rest.starts_with(':') {
            self.rest = at;
            return None;
        }
        Some((key.to_string(), optional))
    }

    /// `int $x, string=, Dog ...$rest): User`: what a callable takes and
    /// returns. A part nothing reads is any value.
    /// It is an object of the class `on`, if the type names one.
    fn signature(&mut self, on: Option<String>) -> Option<WrittenType> {
        let mut takes = Vec::new();
        let mut form = CallableForm { on, open: false };
        while !self.eat(")") {
            let takes_one = self.union().unwrap_or_else(unknown);
            let _ = self.eat("&") | self.eat("=");
            match self.eat("...") {
                true => form.open = true,
                false => takes.push(takes_one),
            }
            if self.eat("$") {
                self.word();
            }
            if !self.eat(",") && !self.rest.trim_start().starts_with(')') {
                return None;
            }
        }
        let returns = self.eat(":").then(|| self.postfixed()).flatten();
        Some(WrittenType::callable(takes, form, returns.unwrap_or_else(unknown)))
    }
}

/// The class of what a `foreach` takes that is no array.
const TRAVERSABLE: &str = "\\Traversable";

/// `array<K, V>`, a list being one under `ListIntoMap`.
fn array(mut args: Vec<WrittenType>) -> Option<WrittenType> {
    Some(match (args.pop(), args.pop()) {
        (Some(value), key) => WrittenType::map(key.unwrap_or_else(array_key), value),
        (None, _) => WrittenType::Says(StatedType::any_map()),
    })
}

/// What an array spelled without its key type is indexed by.
fn array_key() -> WrittenType {
    let either = [StatedType::number(), StatedType::string()].map(|t| Some(WrittenType::Says(t)));
    WrittenType::any_of(either.into()).unwrap_or_else(unknown)
}

/// How the type `word` is read as stands to what it means.
fn read_as(word: &str, names: Option<&DocNames>) -> ReadAs {
    let spelled = names.and_then(|names| match names.0.contains_key(word) {
        true => Some(ReadAs::Wider),
        false => {
            let word = vocabulary().words.get(word)?;
            let some = if word.some { ReadAs::Wider } else { ReadAs::Whole };
            Some(word.is.split('|').map(|w| read_as(w, None)).fold(some, ReadAs::max))
        }
    });
    spelled.unwrap_or_else(|| match word.to_ascii_lowercase().as_str() {
        "int" | "float" | "true" | "false" => ReadAs::Wider,
        "callable" => ReadAs::Other,
        _ => ReadAs::Whole,
    })
}

/// The type one name spells, under a docblock's `names`. A class spelling
/// resolves through the use-map at its site.
fn head<'w>(word: &'w str, names: Option<&DocNames>) -> Head<'w> {
    if let Some(names) = names {
        if let Some(named) = names.0.get(word) {
            return Head::Is(named.clone());
        }
        if let Some(spelled) = vocabulary().words.get(word) {
            return match spelled.is.contains('|') {
                true => Head::Is(declared(spelled.is)),
                false => head(spelled.is, Some(names)),
            };
        }
        match word {
            "list" => return Head::List,
            "class-string" => return Head::ClassName,
            _ => {}
        }
    }
    let says = |t| Head::Is(Some(WrittenType::Says(t)));
    let relative = |r| Head::Is(Some(WrittenType::relative(r)));
    match word.to_ascii_lowercase().as_str() {
        "self" => relative(RelativeClass::Enclosing),
        "static" => relative(RelativeClass::Called),
        "parent" => relative(RelativeClass::Super),
        "int" | "float" => says(StatedType::number()),
        "string" => says(StatedType::string()),
        "bool" | "true" | "false" => says(StatedType::boolean()),
        "null" => says(StatedType::null()),
        // A callable's body is not in its type.
        "callable" => Head::Callable,
        "array" => Head::Array,
        "iterable" => Head::Iterable,
        "" | "object" | "mixed" | "void" | "never" => Head::Is(None),
        // One of a tool's own that the vocabulary lacks: no class has a `-`.
        _ if word.contains('-') => Head::Is(None),
        _ => Head::Class(word),
    }
}

/// The text a string literal holds, its quotes and escapes read. `None` where
/// the source does not fix it (a variable in it) or an escape is spelled
/// that this doesn't read (`\x41`, `\u{e9}`).
pub fn php_string(literal: &str) -> Option<String> {
    let quote = literal.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let inner = literal[1..].strip_suffix(quote)?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        match (quote, c) {
            (_, '\\') => match (quote, next) {
                (_, Some(e)) if e == '\\' || e == quote || (quote == '"' && e == '$') => {
                    out.push(e);
                    chars.next();
                }
                ('"', Some(e)) if "ntrvefxu01234567".contains(e) => return None,
                _ => out.push(c),
            },
            ('"', '$') if next.is_some_and(|n| n == '{' || n == '_' || n.is_alphabetic()) => return None,
            _ => out.push(c),
        }
    }
    Some(out)
}
