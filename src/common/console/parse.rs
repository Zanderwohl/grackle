//! Reading a typed line.
//!
//! Spaces part the line into words, except inside double quotes, where `\"` and `\\` stand for a
//! quote and a backslash. The first word is the command. A later word is `name:value` when what
//! comes before its first colon is the name of one of the command's arguments and no quote came
//! before that colon. Any other word with a colon is refused as naming an unknown argument, except
//! by a command with a positional [`ArgType::Map`], which takes it as a bare value, colon and all,
//! so `default:arena` reaches it whole. Bare values go, in order, to the positional arguments that
//! were not given by name.
//!
//! A value that starts with `[` is a list, `[a, b, c]`: its items are parted by commas, spaces
//! around them are dropped, and an item with a space, a comma or a bracket in it is quoted. Only
//! a player argument takes one.

use serde::{Deserialize, Serialize};

use super::{find, Arg, ArgType, Command, COMMANDS};
use crate::get;

const ME: &str = "@me";
const ALL: &str = "@all";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerArg {
    Me,
    All,
    Named(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    /// One for a single value, any number for a list.
    Players(Vec<PlayerArg>),
    Choice(&'static str),
    Seconds(f64),
    /// A bool left out where its default is empty.
    Unset,
}

/// Owned strings throughout, since the authority sends one back when it reads a line differently
/// from the client that sent it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    UnclosedQuote,
    UnclosedList,
    /// An empty item, an item with an unquoted space or bracket in it, or text after the `]`.
    BadList,
    UnknownCommand { name: String },
    UnknownArg { command: String, arg: String },
    Repeated { arg: String },
    /// More bare values than positional arguments left to take them.
    TooManyValues { command: String, most: usize },
    Missing { arg: String },
    /// `kind` is [`ArgType::name`], worded by whoever refused it.
    BadValue { arg: String, kind: String, value: String },
}

impl ParseError {
    pub fn words(&self) -> String {
        match self {
            ParseError::UnclosedQuote => get!("console.errors.unclosed_quote"),
            ParseError::UnclosedList => get!("console.errors.unclosed_list"),
            ParseError::BadList => get!("console.errors.bad_list"),
            ParseError::UnknownCommand { name } => get!("console.errors.unknown_command", "name", name),
            ParseError::UnknownArg { command, arg } => get!("console.errors.unknown_arg", "command", command, "arg", arg),
            ParseError::Repeated { arg } => get!("console.errors.repeated", "arg", arg),
            ParseError::TooManyValues { command, most } => get!("console.errors.too_many_values", "command", command, "most", most),
            ParseError::Missing { arg } => get!("console.errors.missing", "arg", arg),
            ParseError::BadValue { arg, kind, value } => get!("console.errors.bad_value", "arg", arg, "kind", kind, "value", value),
        }
    }
}

/// A command and a value for each of its arguments, in the order the command lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    pub command: &'static Command,
    values: Vec<Value>,
}

impl Invocation {
    /// Panics for a name the command does not have, or one of another type.
    fn value(&self, name: &str) -> &Value {
        let index = self.command.args.iter().position(|arg| arg.name == name);
        &self.values[index.unwrap_or_else(|| panic!("{} has no argument {name}", self.command.name))]
    }

    pub fn int(&self, name: &str) -> i64 {
        match self.value(name) {
            Value::Int(value) => *value,
            other => panic!("{name} is {other:?}, not an integer"),
        }
    }

    pub fn float(&self, name: &str) -> f64 {
        match self.value(name) {
            Value::Float(value) => *value,
            other => panic!("{name} is {other:?}, not a number"),
        }
    }

    pub fn text(&self, name: &str) -> &str {
        match self.value(name) {
            Value::Text(value) => value,
            other => panic!("{name} is {other:?}, not text"),
        }
    }

    pub fn bool(&self, name: &str) -> bool {
        match self.value(name) {
            Value::Bool(value) => *value,
            other => panic!("{name} is {other:?}, not true or false"),
        }
    }

    pub fn maybe_bool(&self, name: &str) -> Option<bool> {
        match self.value(name) {
            Value::Bool(value) => Some(*value),
            Value::Unset => None,
            other => panic!("{name} is {other:?}, not true or false"),
        }
    }

    pub fn players(&self, name: &str) -> &[PlayerArg] {
        match self.value(name) {
            Value::Players(value) => value,
            other => panic!("{name} is {other:?}, not players"),
        }
    }

    pub fn choice(&self, name: &str) -> &'static str {
        match self.value(name) {
            Value::Choice(value) => value,
            other => panic!("{name} is {other:?}, not a choice"),
        }
    }

    pub fn seconds(&self, name: &str) -> f64 {
        match self.value(name) {
            Value::Seconds(value) => *value,
            other => panic!("{name} is {other:?}, not a time"),
        }
    }
}

/// `4s`, `3m44s`, `1h`, `2h40s`: hours, minutes and seconds, each at most once and in that order,
/// at least one of them, matched without regard to case. Only the seconds may have a fraction.
pub fn seconds_of(text: &str) -> Option<f64> {
    const UNITS: [(char, f64); 3] = [('h', 3600.0), ('m', 60.0), ('s', 1.0)];
    let (mut total, mut number, mut next_unit) = (0.0, String::new(), 0);
    for c in text.chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_digit() || c == '.' {
            number.push(c);
            continue;
        }
        let place = UNITS.iter().position(|(unit, _)| *unit == c)?;
        let fraction_allowed = UNITS[place].0 == 's';
        if place < next_unit || number.is_empty() || (number.contains('.') && !fraction_allowed) {
            return None;
        }
        let amount: f64 = number.parse().ok()?;
        total += amount * UNITS[place].1;
        number.clear();
        next_unit = place + 1;
    }
    // Stored as f32 seconds, so a total past f32's range would be infinite.
    (number.is_empty() && next_unit > 0 && (total as f32).is_finite()).then_some(total)
}

/// Letters and digits, starting with a letter, which leaves brackets and braces free for values.
pub fn is_arg_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric())
}

/// A value as typed, before its argument's type is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Raw {
    One(String),
    Many(Vec<String>),
}

impl Raw {
    fn shown(&self) -> String {
        match self {
            Raw::One(text) => text.clone(),
            Raw::Many(items) => format!("[{}]", items.join(", ")),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Word {
    name: Option<String>,
    value: Raw,
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn skip_spaces(chars: &mut Chars) {
    while chars.next_if(|c| c.is_whitespace()).is_some() {}
}

/// The rest of a quoted stretch, its opening quote already taken.
fn quoted(chars: &mut Chars, into: &mut String) -> Result<(), ParseError> {
    loop {
        match chars.next() {
            None => return Err(ParseError::UnclosedQuote),
            Some('"') => return Ok(()),
            Some('\\') => match chars.next_if(|next| matches!(next, '"' | '\\')) {
                Some(escaped) => into.push(escaped),
                None => into.push('\\'),
            },
            Some(c) => into.push(c),
        }
    }
}

/// The rest of a list, its `[` already taken, through its `]`.
fn list(chars: &mut Chars) -> Result<Vec<String>, ParseError> {
    let mut items = Vec::new();
    skip_spaces(chars);
    if chars.next_if_eq(&']').is_some() {
        return Ok(items);
    }
    loop {
        skip_spaces(chars);
        let (mut item, mut any) = (String::new(), false);
        loop {
            match chars.peek() {
                None => return Err(ParseError::UnclosedList),
                Some(',' | ']') => break,
                Some(c) if c.is_whitespace() => break,
                Some('[') => return Err(ParseError::BadList),
                Some('"') => {
                    chars.next();
                    quoted(chars, &mut item)?;
                }
                Some(&c) => {
                    chars.next();
                    item.push(c);
                }
            }
            any = true;
        }
        if !any {
            return Err(ParseError::BadList);
        }
        items.push(item);
        skip_spaces(chars);
        match chars.next() {
            Some(',') => {}
            Some(']') => return Ok(items),
            None => return Err(ParseError::UnclosedList),
            Some(_) => return Err(ParseError::BadList),
        }
    }
}

fn words(line: &str) -> Result<Vec<Word>, ParseError> {
    let mut found = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        skip_spaces(&mut chars);
        if chars.peek().is_none() {
            return Ok(found);
        }
        let (mut name, mut text, mut any_quoted) = (None, String::new(), false);
        let mut many = None;
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            match c {
                '"' => {
                    any_quoted = true;
                    quoted(&mut chars, &mut text)?;
                }
                ':' if name.is_none() && !any_quoted && is_arg_name(&text) => name = Some(std::mem::take(&mut text)),
                '[' if text.is_empty() && !any_quoted => {
                    many = Some(list(&mut chars)?);
                    if chars.peek().is_some_and(|next| !next.is_whitespace()) {
                        return Err(ParseError::BadList);
                    }
                    break;
                }
                c => text.push(c),
            }
        }
        found.push(Word { name, value: many.map_or(Raw::One(text), Raw::Many) });
    }
}

pub(super) fn value(arg: &Arg, raw: &Raw) -> Result<Value, ParseError> {
    let refused = || ParseError::BadValue { arg: arg.name.to_owned(), kind: arg.kind.name(), value: raw.shown() };
    let player = |text: &str| match text {
        text if text.eq_ignore_ascii_case(ME) => Ok(PlayerArg::Me),
        text if text.eq_ignore_ascii_case(ALL) => Ok(PlayerArg::All),
        // Nobody is named with a leading `@`, so anything else there is a mistyped `@me`.
        text if text.is_empty() || text.starts_with('@') => Err(refused()),
        text => Ok(PlayerArg::Named(text.to_owned())),
    };
    let text = match (raw, arg.kind) {
        (Raw::Many(items), ArgType::Player) => return items.iter().map(|item| player(item)).collect::<Result<_, _>>().map(Value::Players),
        (Raw::Many(_), _) => return Err(refused()),
        (Raw::One(text), _) => text.as_str(),
    };
    match arg.kind {
        ArgType::Int => text.parse().map(Value::Int).map_err(|_| refused()),
        ArgType::Float => text.parse().ok().filter(|number: &f64| number.is_finite()).map(Value::Float).ok_or_else(refused),
        ArgType::Text | ArgType::Map => Ok(Value::Text(text.to_owned())),
        ArgType::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "enabled" | "1" => Ok(Value::Bool(true)),
            "false" | "off" | "no" | "disabled" | "0" => Ok(Value::Bool(false)),
            _ => Err(refused()),
        },
        ArgType::Time => seconds_of(text).map(Value::Seconds).ok_or_else(refused),
        ArgType::Player => player(text).map(|one| Value::Players(vec![one])),
        ArgType::Choice(choices) => {
            choices.iter().find(|choice| choice.eq_ignore_ascii_case(text)).map(|choice| Value::Choice(choice)).ok_or_else(refused)
        }
    }
}

/// `None` for a line with nothing on it.
pub fn parse(line: &str) -> Result<Option<Invocation>, ParseError> {
    parse_with(COMMANDS, line)
}

pub fn parse_with(commands: &'static [Command], line: &str) -> Result<Option<Invocation>, ParseError> {
    let mut words = words(line)?.into_iter();
    let Some(first) = words.next() else { return Ok(None) };
    let typed = match first.name {
        Some(name) => format!("{name}:{}", first.value.shown()),
        None => first.value.shown(),
    };
    let Some(command) = find(commands, &typed) else { return Err(ParseError::UnknownCommand { name: typed }) };

    let mut given: Vec<Option<Raw>> = vec![None; command.args.len()];
    let mut bare = Vec::new();
    // Blamed if the bare values overflow: the last word with a colon is more likely a misspelled
    // name than the map.
    let mut not_an_arg = None;
    for word in words {
        let Some(name) = word.name else {
            bare.push(word.value);
            continue;
        };
        let Some(index) = command.args.iter().position(|arg| arg.name == name) else {
            let takes_a_map = command.args.iter().any(|arg| arg.positional && arg.kind == ArgType::Map);
            let (Raw::One(text), true) = (word.value, takes_a_map) else {
                return Err(ParseError::UnknownArg { command: command.name.to_owned(), arg: name });
            };
            bare.push(Raw::One(format!("{name}:{text}")));
            not_an_arg = Some(name);
            continue;
        };
        if given[index].replace(word.value).is_some() {
            return Err(ParseError::Repeated { arg: name });
        }
    }
    let unnamed: Vec<usize> = (0..command.args.len()).filter(|&index| command.args[index].positional && given[index].is_none()).collect();
    if bare.len() > unnamed.len() {
        return Err(match not_an_arg {
            Some(arg) => ParseError::UnknownArg { command: command.name.to_owned(), arg },
            None => ParseError::TooManyValues { command: command.name.to_owned(), most: unnamed.len() },
        });
    }
    for (index, text) in unnamed.into_iter().zip(bare) {
        given[index] = Some(text);
    }

    let mut values = Vec::with_capacity(command.args.len());
    for (arg, given) in command.args.iter().zip(given) {
        let raw = match (given, arg.default) {
            (Some(raw), _) => raw,
            (None, Some("")) if arg.kind == ArgType::Bool => {
                values.push(Value::Unset);
                continue;
            }
            (None, Some(default)) => Raw::One(default.to_owned()),
            (None, None) => return Err(ParseError::Missing { arg: arg.name.to_owned() }),
        };
        values.push(value(arg, &raw)?);
    }
    Ok(Some(Invocation { command, values }))
}

#[cfg(test)]
mod tests {
    use super::super::{CommandId, Permission};
    use super::*;

    const fn positional(name: &'static str, kind: ArgType) -> Arg {
        Arg { name, kind, positional: true, default: None }
    }

    static TEST: &[Command] = &[
        Command {
            id: CommandId::Help,
            name: "mycommand",
            abbreviations: &["mc"],
            permission: Permission::Everyone,
            args: &[
                positional("a", ArgType::Text),
                positional("b", ArgType::Text),
                positional("c", ArgType::Text),
                positional("d", ArgType::Text),
            ],
        },
        Command {
            id: CommandId::Help,
            name: "mapped",
            abbreviations: &[],
            permission: Permission::Everyone,
            args: &[positional("action", ArgType::Text), positional("map", ArgType::Map)],
        },
        Command {
            id: CommandId::Help,
            name: "typed",
            abbreviations: &[],
            permission: Permission::Everyone,
            args: &[
                positional("who", ArgType::Player),
                Arg { name: "count", kind: ArgType::Int, positional: true, default: Some("1") },
                Arg { name: "scale", kind: ArgType::Float, positional: false, default: Some("1.5") },
                Arg { name: "how", kind: ArgType::Choice(&["soft", "hard"]), positional: false, default: Some("soft") },
                Arg { name: "note2", kind: ArgType::Text, positional: false, default: None },
            ],
        },
    ];

    fn read(line: &str) -> Result<Invocation, ParseError> {
        parse_with(TEST, line).map(|read| read.expect("a blank line"))
    }

    fn abcd(line: &str) -> [String; 4] {
        let read = read(line).unwrap_or_else(|error| panic!("{line}: {error:?}"));
        ["a", "b", "c", "d"].map(|name| read.text(name).to_owned())
    }

    /// Fails if a positional argument given by name still takes a bare value's place, or bare
    /// values lose their order.
    #[test]
    fn bare_values_fill_the_positionals_not_given_by_name() {
        let expected = ["a_val", "b_val", "c_val", "d_val"].map(str::to_owned);
        assert_eq!(abcd("mycommand a_val b_val c_val d_val"), expected);
        assert_eq!(abcd("mycommand a_val d_val b:b_val c:c_val"), expected);
        assert_eq!(abcd("mycommand d:d_val b:b_val a:a_val c:c_val"), expected);
        assert_eq!(abcd("mc b:b_val a_val c_val d_val"), expected, "an abbreviation, and a name before the bare values");
    }

    #[test]
    fn a_line_is_refused_for_what_is_wrong_with_it() {
        let command = || "mycommand".to_owned();
        assert_eq!(parse_with(TEST, "   "), Ok(None));
        assert_eq!(read("nothing a"), Err(ParseError::UnknownCommand { name: "nothing".into() }));
        assert_eq!(read("mycommand a b c"), Err(ParseError::Missing { arg: "d".into() }));
        assert_eq!(read("mycommand a b c d e"), Err(ParseError::TooManyValues { command: command(), most: 4 }));
        assert_eq!(read("mycommand a b c d a:e"), Err(ParseError::TooManyValues { command: command(), most: 3 }));
        assert_eq!(read("mycommand a:1 a:2 b c d"), Err(ParseError::Repeated { arg: "a".into() }));
        assert_eq!(read("mycommand a b c d e:1"), Err(ParseError::UnknownArg { command: command(), arg: "e".into() }));
        assert_eq!(read("mycommand a b c \"d"), Err(ParseError::UnclosedQuote));
    }

    /// Fails if a quote stops keeping spaces and colons, an escape is lost, or a colon after the
    /// first splits a word again.
    #[test]
    fn quotes_keep_spaces_and_only_the_first_colon_splits() {
        assert_eq!(abcd(r#"mycommand "one two" b:"three four" c:x:y d:"#), ["one two", "three four", "x:y", ""].map(str::to_owned));
        assert_eq!(abcd(r#"mycommand "b:1" "say \"hi\" \\ there" "" 12:30"#), ["b:1", r#"say "hi" \ there"#, "", "12:30"].map(str::to_owned));
        assert_eq!(abcd(r#"mycommand half" quoted" x_1:2 @me:3 d"#), ["half quoted", "x_1:2", "@me:3", "d"].map(str::to_owned));
    }

    #[test]
    fn values_are_read_as_their_arguments_type() {
        let read = read(r#"typed "Ada Lovelace" 3 scale:0.25 how:HARD note2:"a b""#).unwrap();
        assert_eq!(read.players("who"), [PlayerArg::Named("Ada Lovelace".into())]);
        assert_eq!((read.int("count"), read.float("scale"), read.choice("how"), read.text("note2")), (3, 0.25, "hard", "a b"));

        let defaults = self::read("typed @Me note2:x").unwrap();
        assert_eq!(defaults.players("who"), [PlayerArg::Me]);
        assert_eq!((defaults.int("count"), defaults.float("scale"), defaults.choice("how")), (1, 1.5, "soft"));

        let refused = |line: &str, arg: &str| match self::read(line) {
            Err(ParseError::BadValue { arg: named, .. }) => assert_eq!(named, arg, "{line}"),
            other => panic!("{line} read as {other:?}"),
        };
        refused("typed ada three note2:x", "count");
        refused("typed ada scale:nan note2:x", "scale");
        refused("typed ada how:medium note2:x", "how");
        refused("typed @you note2:x", "who");
        refused("typed [ada, @you] note2:x", "who");
        refused("typed ada [1, 2] note2:x", "count");
    }

    /// Fails if a list is parted at its spaces, a quoted item loses its commas or brackets, or a
    /// malformed list is read as something.
    #[test]
    fn a_player_takes_a_list_or_everybody() {
        let who = |line: &str| read(line).unwrap_or_else(|error| panic!("{line}: {error:?}")).players("who").to_vec();
        let named = |name: &str| PlayerArg::Named(name.to_owned());
        assert_eq!(who("typed [ada, bo ,cy] note2:x"), [named("ada"), named("bo"), named("cy")]);
        assert_eq!(who(r#"typed note2:x who:[ "Ada Lovelace" , "a,b" , "[tag] Bo", @me, @ALL ]"#), [named("Ada Lovelace"), named("a,b"), named("[tag] Bo"), PlayerArg::Me, PlayerArg::All]);
        assert_eq!(who("typed [] note2:x"), []);
        assert_eq!(who("typed @all note2:x"), [PlayerArg::All]);
        assert_eq!(who("typed a[b] note2:x"), [named("a[b]")], "a bracket after the start is not a list");

        for (line, error) in [
            ("typed [ada, bo note2:x", ParseError::BadList),
            ("typed [ada, bo", ParseError::UnclosedList),
            ("typed [ada bo] note2:x", ParseError::BadList),
            ("typed [ada,,bo] note2:x", ParseError::BadList),
            ("typed [ada,] note2:x", ParseError::BadList),
            ("typed [ada, [bo]] note2:x", ParseError::BadList),
            ("typed [ada]x note2:x", ParseError::BadList),
            (r#"typed [ada, "bo] note2:x"#, ParseError::UnclosedQuote),
        ] {
            assert_eq!(read(line), Err(error), "{line}");
        }
    }

    /// Fails if a word whose prefix names no argument is split at its colon, or a misspelled
    /// name past the last positional is not blamed on that name.
    #[test]
    fn a_colon_after_no_arguments_name_stays_in_a_map() {
        let mapped = |line: &str| read(line).map(|read| (read.text("action").to_owned(), read.text("map").to_owned()));
        assert_eq!(mapped("mapped add default:arena"), Ok(("add".into(), "default:arena".into())));
        assert_eq!(mapped("mapped map:default:arena add"), Ok(("add".into(), "default:arena".into())));
        assert_eq!(read("mapped add default:arena extra:1"), Err(ParseError::UnknownArg { command: "mapped".into(), arg: "extra".into() }));
        assert_eq!(read("mapped add e:[1, 2]"), Err(ParseError::UnknownArg { command: "mapped".into(), arg: "e".into() }));
        assert_eq!(read("mycommand a b e:1 d"), Err(ParseError::UnknownArg { command: "mycommand".into(), arg: "e".into() }), "a command with no map took a misspelled name as a value");
    }

    #[test]
    fn a_time_is_hours_minutes_and_seconds_in_order() {
        for (text, seconds) in [
            ("4s", 4.0),
            ("3m44s", 224.0),
            ("2m", 120.0),
            ("1h", 3600.0),
            ("1h2m", 3720.0),
            ("4h3m33s", 14613.0),
            ("2h40s", 7240.0),
            ("0s", 0.0),
            ("1.5s", 1.5),
            ("90S", 90.0),
            ("1H30M", 5400.0),
        ] {
            assert_eq!(seconds_of(text), Some(seconds), "{text}");
        }
        for text in ["", "4", "s", "1m1h", "1s1s", "1h 2m", "1.5m", "1..2s", "-1s", "2d", "1m2", "1000000000000000000000000000000000000h"] {
            assert_eq!(seconds_of(text), None, "{text}");
        }
    }

    /// Fails if a left-out bool with an empty default is not unset, or such text is not empty.
    #[test]
    fn an_empty_default_leaves_a_bool_unset() {
        let noclip = |line: &str| parse(line).unwrap().unwrap().maybe_bool("enabled");
        assert_eq!(noclip("noclip @me"), None);
        assert_eq!(noclip("noclip @me off"), Some(false));
        assert_eq!(noclip(r#"noclip "Ada Lovelace" enabled:yes"#), Some(true));
        assert_eq!(parse("help").unwrap().unwrap().text("command"), "");
    }

    #[test]
    fn a_bool_takes_on_off_and_the_other_spellings() {
        let arg = positional("enabled", ArgType::Bool);
        for (text, on) in [("on", true), ("Yes", true), ("enabled", true), ("TRUE", true), ("1", true), ("off", false), ("no", false), ("Disabled", false), ("false", false), ("0", false)] {
            assert_eq!(value(&arg, &Raw::One(text.into())), Ok(Value::Bool(on)), "{text}");
        }
        assert!(value(&arg, &Raw::One("maybe".into())).is_err());
    }

    #[test]
    fn an_argument_name_is_letters_and_digits_after_a_letter() {
        for name in ["a", "Abc", "note2", "x1y2"] {
            assert!(is_arg_name(name), "{name}");
        }
        for name in ["", "2nd", "a_b", "a-b", "a b", "é", "@me", "a(b"] {
            assert!(!is_arg_name(name), "{name}");
        }
    }
}
