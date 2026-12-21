//! The developer console's commands: each one's name, arguments and permission, and the help
//! text made from them. [`parse`] reads a typed line into an [`Invocation`];
//! [`crate::game::console`] acts on it, on the authority.
//!
//! A command's summary, description and each argument's description are lang strings, under
//! `console.commands.{name}`.

mod parse;

pub use parse::{is_arg_name, parse, parse_with, seconds_of, Invocation, ParseError, PlayerArg, Value};

use crate::get;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandId {
    Help,
    Kill,
    Noclip,
    BotsEnabled,
    BotSkill,
    BotFill,
    BotOnlyMatches,
    ServerName,
    ServerMotd,
    Discoverable,
    List,
    Unlist,
    FragLimit,
    RoundPre,
    RoundPost,
    RoundTimeLimit,
    RoundTimeBetween,
    RespawnTime,
    RoundStart,
    RoundEnd,
    RoundSkip,
    MapAllow,
    MapDeny,
    MapNext,
    Kick,
    Op,
    Deop,
    Ban,
    Unban,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Everyone,
    /// The player at a solo game, at the window a server was hosted from, or any operator
    /// ([`crate::common::live_config`]).
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgType {
    Int,
    Float,
    Text,
    /// `on` or `off`, and `true`, `false`, `yes`, `no`, `enabled`, `disabled`, `1` and `0`.
    Bool,
    /// `1h2m3s`, read into seconds ([`parse::seconds_of`]).
    Time,
    /// `name` or `pack:name`, read as text. A command with a positional one takes a word whose
    /// colon follows no argument's name as a bare value ([`parse`]).
    Map,
    /// A player's name, `@me`, `@all`, or a list of those.
    Player,
    /// One of these, matched without regard to case.
    Choice(&'static [&'static str]),
}

impl ArgType {
    pub fn name(self) -> String {
        match self {
            ArgType::Int => get!("console.types.int"),
            ArgType::Float => get!("console.types.float"),
            ArgType::Text => get!("console.types.text"),
            ArgType::Bool => "on|off".to_owned(),
            ArgType::Time => get!("console.types.time"),
            ArgType::Map => get!("console.types.map"),
            ArgType::Player => get!("console.types.player"),
            ArgType::Choice(choices) => choices.join("|"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arg {
    /// Letters and digits, starting with a letter ([`is_arg_name`]).
    pub name: &'static str,
    pub kind: ArgType,
    /// May be given without its name. A keyword argument is given only as `name:value`.
    pub positional: bool,
    /// As typed, so it is read by the same rule as a typed value. `None` is required.
    pub default: Option<&'static str>,
}

impl Arg {
    const fn positional(name: &'static str, kind: ArgType) -> Self {
        Arg { name, kind, positional: true, default: None }
    }

    const fn keyword(name: &'static str, kind: ArgType) -> Self {
        Arg { name, kind, positional: false, default: None }
    }

    const fn or(self, default: &'static str) -> Self {
        Arg { default: Some(default), ..self }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub id: CommandId,
    pub name: &'static str,
    pub abbreviations: &'static [&'static str],
    pub permission: Permission,
    pub args: &'static [Arg],
}

impl Command {
    pub fn summary(&self) -> String {
        get!(format!("console.commands.{}.summary", self.name))
    }

    pub fn description(&self) -> String {
        get!(format!("console.commands.{}.description", self.name))
    }

    pub fn arg_description(&self, arg: &Arg) -> String {
        get!(format!("console.commands.{}.args.{}", self.name, arg.name))
    }

    /// `name`, or `name (abbreviation, abbreviation)`.
    fn title(&self) -> String {
        match self.abbreviations.is_empty() {
            true => self.name.to_owned(),
            false => format!("{} ({})", self.name, self.abbreviations.join(", ")),
        }
    }

    pub fn usage(&self) -> String {
        let positional = self.args.iter().filter(|arg| arg.positional).map(|arg| match arg.default {
            Some(_) => format!("[{}]", arg.name),
            None => arg.name.to_owned(),
        });
        let keyword = self.args.iter().filter(|arg| !arg.positional).map(|arg| format!("{}:{}", arg.name, arg.kind.name()));
        std::iter::once(self.name.to_owned()).chain(positional).chain(keyword).collect::<Vec<_>>().join(" ")
    }

    pub fn help(&self) -> String {
        let mut args: Vec<&Arg> = self.args.iter().collect();
        args.sort_by_key(|arg| arg.name);
        let rows: Vec<[String; 2]> = args
            .iter()
            .map(|arg| {
                let description = match arg.default {
                    Some(default) if !default.is_empty() => {
                        get!("console.help.with_default", "description", self.arg_description(arg), "default", default)
                    }
                    _ => self.arg_description(arg),
                };
                [format!("{}: {}", arg.name, arg.kind.name()), description]
            })
            .collect();
        let mut text = format!("{}\n\n{}\n\n{}", self.title(), self.description(), get!("console.help.usage", "usage", self.usage()));
        if !rows.is_empty() {
            text.push_str("\n\n");
            text.push_str(&columns(&rows));
        }
        text
    }
}

/// The skills, as [`crate::common::round_settings::BotSkill::key`] words them.
const BOT_SKILLS: &[&str] = &["easy", "normal", "hard", "varied"];
const OPERATOR_LEVELS: &[&str] = &["1", "2", "3"];
pub const LIST_ADD: &str = "add";
pub const LIST_REMOVE: &str = "remove";
pub const KILL_BY_DAMAGE: &str = "damage";
pub const KILL_BY_EXPLODING: &str = "explode";

pub static COMMANDS: &[Command] = &[
    Command {
        id: CommandId::Help,
        name: "help",
        abbreviations: &["h", "?"],
        permission: Permission::Everyone,
        args: &[Arg::positional("command", ArgType::Text).or("")],
    },
    Command {
        id: CommandId::Kill,
        name: "kill",
        abbreviations: &[],
        // Anybody may kill themself; `game::console` asks for the host for anybody else.
        permission: Permission::Everyone,
        args: &[
            Arg::positional("user", ArgType::Player),
            Arg::keyword("method", ArgType::Choice(&[KILL_BY_DAMAGE, KILL_BY_EXPLODING])).or(KILL_BY_DAMAGE),
        ],
    },
    Command {
        id: CommandId::Noclip,
        name: "noclip",
        abbreviations: &[],
        permission: Permission::Host,
        // Left out, it toggles each player named.
        args: &[Arg::positional("user", ArgType::Player), Arg::positional("enabled", ArgType::Bool).or("")],
    },
    // The Server tab's settings, named as `server.toml` names them.
    Command {
        id: CommandId::BotsEnabled,
        name: "bots_enabled",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("enabled", ArgType::Bool)],
    },
    Command {
        id: CommandId::BotSkill,
        name: "bot_skill",
        abbreviations: &["bs"],
        permission: Permission::Host,
        args: &[Arg::positional("skill", ArgType::Choice(BOT_SKILLS))],
    },
    Command {
        id: CommandId::BotFill,
        name: "bot_fill",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("enabled", ArgType::Bool)],
    },
    Command {
        id: CommandId::BotOnlyMatches,
        name: "bot_only_matches",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("enabled", ArgType::Bool)],
    },
    Command {
        id: CommandId::ServerName,
        name: "server_name",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("name", ArgType::Text)],
    },
    Command {
        id: CommandId::ServerMotd,
        name: "server_motd",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("motd", ArgType::Text)],
    },
    Command { id: CommandId::List, name: "list", abbreviations: &[], permission: Permission::Host, args: &[] },
    Command { id: CommandId::Unlist, name: "unlist", abbreviations: &[], permission: Permission::Host, args: &[] },
    Command {
        id: CommandId::Discoverable,
        name: "discoverable",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("enabled", ArgType::Bool)],
    },
    Command {
        id: CommandId::FragLimit,
        name: "frag_limit",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("frags", ArgType::Int)],
    },
    Command {
        id: CommandId::RoundPre,
        name: "round_pre",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("time", ArgType::Time)],
    },
    Command {
        id: CommandId::RoundPost,
        name: "round_post",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("time", ArgType::Time)],
    },
    Command {
        id: CommandId::RoundTimeLimit,
        name: "round_time_limit",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("time", ArgType::Time)],
    },
    Command {
        id: CommandId::RoundTimeBetween,
        name: "round_time_between",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("time", ArgType::Time)],
    },
    Command {
        id: CommandId::RespawnTime,
        name: "respawn_time",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("time", ArgType::Time)],
    },
    Command {
        id: CommandId::RoundStart,
        name: "round_start",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[],
    },
    Command {
        id: CommandId::RoundEnd,
        name: "round_end",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[],
    },
    Command {
        id: CommandId::RoundSkip,
        name: "round_skip",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[],
    },
    Command {
        id: CommandId::MapAllow,
        name: "map_allow",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("action", ArgType::Choice(&[LIST_ADD, LIST_REMOVE])), Arg::positional("map", ArgType::Map)],
    },
    Command {
        id: CommandId::MapDeny,
        name: "map_deny",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("action", ArgType::Choice(&[LIST_ADD, LIST_REMOVE])), Arg::positional("map", ArgType::Map)],
    },
    Command {
        id: CommandId::MapNext,
        name: "map_next",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("map", ArgType::Map)],
    },
    Command {
        id: CommandId::Kick,
        name: "kick",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("user", ArgType::Player)],
    },
    // A user is typed as a name rather than a `Player`, since they may not be connected.
    Command {
        id: CommandId::Op,
        name: "op",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("user", ArgType::Text), Arg::positional("level", ArgType::Choice(OPERATOR_LEVELS))],
    },
    Command {
        id: CommandId::Deop,
        name: "deop",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("user", ArgType::Text)],
    },
    Command {
        id: CommandId::Ban,
        name: "ban",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("user", ArgType::Text), Arg::positional("reason", ArgType::Text).or("")],
    },
    Command {
        id: CommandId::Unban,
        name: "unban",
        abbreviations: &[],
        permission: Permission::Host,
        args: &[Arg::positional("user", ArgType::Text)],
    },
];

/// A time as [`seconds_of`] reads it: `1h2m3s`, leaving out a unit that is zero, `0s` for none.
pub fn time_text(seconds: f64) -> String {
    // Rounded to the millisecond before it is split, so 59.9996 s is 1m and not 60s.
    let millis = (seconds * 1000.0).round() as u64;
    let (whole, fraction) = (millis / 1000, (millis % 1000) as f64 / 1000.0);
    let (hours, minutes, secs) = (whole / 3600, whole / 60 % 60, whole % 60);
    let mut text = String::new();
    if hours > 0 {
        text.push_str(&format!("{hours}h"));
    }
    if minutes > 0 {
        text.push_str(&format!("{minutes}m"));
    }
    if secs > 0 || fraction > 0.0 || text.is_empty() {
        let secs = secs as f64 + fraction;
        text.push_str(&format!("{secs}s"));
    }
    text
}

pub fn find(commands: &'static [Command], name: &str) -> Option<&'static Command> {
    commands.iter().find(|command| command.name == name || command.abbreviations.contains(&name))
}

/// Sorted by name.
pub fn table(commands: &[Command]) -> String {
    let mut sorted: Vec<&Command> = commands.iter().collect();
    sorted.sort_by_key(|command| command.name);
    let rows: Vec<[String; 3]> = sorted
        .iter()
        .map(|command| {
            let abbreviations = match command.abbreviations.is_empty() {
                true => String::new(),
                false => format!("({})", command.abbreviations.join(", ")),
            };
            [command.name.to_owned(), abbreviations, command.summary()]
        })
        .collect();
    columns(&rows)
}

/// Columns are padded with spaces, so the console must draw them in a fixed-pitch font.
fn columns<const N: usize>(rows: &[[String; N]]) -> String {
    const GAP: usize = 2;
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..N).map(width).collect();
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (column, cell) in row.iter().enumerate() {
                line.push_str(cell);
                if column + 1 < N {
                    line.extend(std::iter::repeat_n(' ', widths[column] + GAP - cell.chars().count()));
                }
            }
            line.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::round_settings::BotSkill;

    /// Fails for a command or argument with no lang string, an argument name the parser could
    /// never read, a default that is not a value of its type, or two commands answering one name.
    #[test]
    fn every_command_is_described_and_readable() {
        let missing = |text: String| text.starts_with('<');
        let mut names: Vec<&str> = Vec::new();
        for command in COMMANDS {
            assert!(!missing(command.summary()), "{} has no summary", command.name);
            assert!(!missing(command.description()), "{} has no description", command.name);
            for name in std::iter::once(command.name).chain(command.abbreviations.iter().copied()) {
                assert!(!names.contains(&name), "two commands answer to {name}");
                assert!(!name.contains([' ', ':', '"']), "{name} could not be typed");
                names.push(name);
            }
            for (index, arg) in command.args.iter().enumerate() {
                assert!(is_arg_name(arg.name), "{}'s {} is not an argument name", command.name, arg.name);
                assert!(!missing(command.arg_description(arg)), "{}'s {} has no description", command.name, arg.name);
                assert!(!command.args[..index].iter().any(|other| other.name == arg.name), "{} has two {}", command.name, arg.name);
                if arg.default == Some("") && !matches!(arg.kind, ArgType::Text | ArgType::Map) {
                    assert_eq!(arg.kind, ArgType::Bool, "{}'s {} has an empty default, which only a bool reads", command.name, arg.name);
                } else if let Some(default) = arg.default {
                    assert!(parse::value(arg, &parse::Raw::One(default.to_owned())).is_ok(), "{}'s {} defaults to {default}, which it would refuse", command.name, arg.name);
                }
            }
        }
    }

    #[test]
    fn a_time_is_written_as_it_would_be_typed() {
        for (seconds, text) in [(0.0, "0s"), (4.0, "4s"), (224.0, "3m44s"), (120.0, "2m"), (3600.0, "1h"), (3720.0, "1h2m"), (14613.0, "4h3m33s"), (7240.0, "2h40s"), (1.5, "1.5s")] {
            assert_eq!(time_text(seconds), text);
            assert_eq!(seconds_of(text), Some(seconds), "{text} does not read back");
        }
        assert_eq!(time_text(59.9996), "1m");
        assert_eq!(time_text(119.9997), "2m");
    }

    #[test]
    fn the_operator_levels_are_every_level() {
        let levels: Vec<String> = (1..=crate::common::live_config::LOWEST_LEVEL).map(|level| level.to_string()).collect();
        assert_eq!(OPERATOR_LEVELS.to_vec(), levels);
    }

    #[test]
    fn the_bot_skill_choices_are_the_bot_skills() {
        assert_eq!(BOT_SKILLS.to_vec(), BotSkill::ALL.map(BotSkill::key).to_vec());
    }

    /// Fails if a column of the command table starts at different places on different rows.
    #[test]
    fn the_command_table_lines_its_columns_up() {
        let text = table(COMMANDS);
        let lines: Vec<&str> = text.lines().collect();
        let mut sorted: Vec<&Command> = COMMANDS.iter().collect();
        sorted.sort_by_key(|command| command.name);
        assert_eq!(lines.len(), sorted.len());
        let second = COMMANDS.iter().map(|command| command.name.len()).max().unwrap() + 2;
        let mut summaries_at = Vec::new();
        for (line, command) in lines.iter().zip(sorted) {
            assert!(line.starts_with(command.name), "{line}");
            match command.abbreviations.is_empty() {
                true => assert!(line[second..].starts_with(' '), "{line}"),
                false => assert!(line[second..].starts_with(&format!("({})", command.abbreviations.join(", "))), "{line}"),
            }
            let summary = command.summary();
            assert!(line.ends_with(&summary), "{line}");
            summaries_at.push(line.len() - summary.len());
        }
        assert!(summaries_at.windows(2).all(|pair| pair[0] == pair[1]), "summaries start at {summaries_at:?}\n{text}");
    }

    #[test]
    fn a_commands_help_lists_its_usage_and_arguments_by_name() {
        let kill = find(COMMANDS, "kill").unwrap();
        assert_eq!(kill.usage(), "kill user method:damage|explode");
        assert_eq!(find(COMMANDS, "noclip").unwrap().usage(), "noclip user [enabled]");
        let help = kill.help();
        let lines: Vec<&str> = help.lines().collect();
        assert_eq!(lines[0], "kill");
        let method = lines.iter().position(|line| line.starts_with("method: damage|explode")).expect("no method row");
        let user = lines.iter().position(|line| line.starts_with(&format!("user: {}", ArgType::Player.name()))).expect("no user row");
        assert!(method < user, "arguments are not in alphabetical order");
        assert!(lines[method].contains(KILL_BY_DAMAGE), "the default is not stated");
        assert_eq!(find(COMMANDS, "bs").unwrap().help().lines().next(), Some("bot_skill (bs)"));
    }
}
