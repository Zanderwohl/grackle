//! What the developer console's commands do. The authority answers every line: a client sends
//! what was typed as a [`ConsoleLine`], and the server parses it again, checks who sent it, acts,
//! and sends a [`Reply`] to that sender alone. [`crate::game::console_window`] answers `help`
//! itself.
//!
//! The host is the player at a solo game, or the window a server is hosted from
//! (`crate::server::HostLink`). A dedicated server has none. Operators, listed in
//! [`crate::common::live_config`], may do everything the host may; their levels decide only
//! who may `op`, `deop` or `ban` whom.

use std::collections::{HashMap, VecDeque};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use lightyear::prelude::client::Client;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::console::{self, time_text, CommandId, Invocation, ParseError, Permission, PlayerArg, KILL_BY_EXPLODING, LIST_ADD};
use crate::common::damage::{DamageSource, PlayerId};
use crate::common::kick::{Kick, KickReason, Leaving};
use crate::common::live_config::{self, Ban, BansFile, LiveConfig, OperatorsFile, Until, WarnOnce, HOST_LEVEL};
use crate::common::match_phase::MatchPhase;
use crate::common::net::{Dedicated, NetSystems};
use crate::common::player_settings::{ClientSettings, PlayerSettings};
use crate::common::round_settings::{BotSkill, RoundSettings, ServerListing, Setting};
use crate::game::death::{Condemned, Dying};
use crate::game::match_cycle::RoundControl;
use crate::game::player::Player;
use crate::game::respawn::{Identity, OurIdentity};
use crate::game::score::Standing;
use crate::get;

/// Characters; the rest of a longer line is cut off by the server.
pub const LINE_LIMIT: usize = 200;
/// From one client in one frame; the rest are dropped.
const LINES_PER_FRAME: usize = 8;
/// A client's lines past [`BURST_LINES`] within these seconds are dropped.
const BURST_SECONDS: f32 = 5.0;
const BURST_LINES: usize = 10;

/// When each client's recent lines arrived, oldest first, and whether it has been told that
/// one was dropped since the last one taken.
#[derive(Default)]
struct Recent {
    at: VecDeque<f32>,
    told: bool,
}

impl Recent {
    fn may_send(&mut self, now: f32) -> bool {
        while self.at.front().is_some_and(|&at| now - at >= BURST_SECONDS) {
            self.at.pop_front();
        }
        if self.at.len() >= BURST_LINES {
            return false;
        }
        self.at.push_back(now);
        self.told = false;
        true
    }
}

/// What this machine's player typed. The authority answers its own; a client's goes over the
/// wire.
#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLine(pub String);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapList {
    Allow,
    Deny,
}

/// A change to a dedicated server's map rotation, which `crate::server::rotation` makes and
/// answers. `map` is as typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RotationEdit {
    List { list: MapList, add: bool, map: String },
    Next { map: String },
}

#[derive(Message, Clone, Debug, PartialEq, Eq)]
pub struct RotationRequest {
    /// As [`Answer::to`].
    pub to: Option<PeerId>,
    pub edit: RotationEdit,
}

/// The answer to one line, worded by the machine that shows it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Reply {
    /// The server read the line differently from the client that sent it.
    Invalid(ParseError),
    HostOnly { command: String },
    /// `@me` from somebody the server has no player for.
    Nobody,
    /// A list or `@all` that the command applies to none of.
    NoPlayers,
    /// More lines than [`BURST_LINES`] within [`BURST_SECONDS`]; said once, and the rest dropped.
    TooFast,
    NoSuchPlayer { name: String },
    SeveralPlayers { name: String },
    NotAlive { name: String },
    Killed { name: String },
    Set(Setting),
    /// A bot, or the host.
    NotAClient { name: String },
    Kicked { name: String },
    /// A solo game keeps no operators or bans.
    NoLiveConfig,
    NoName,
    LevelTooHigh { level: u8 },
    /// The user is an operator at the sender's level or above, or is the host.
    Outranks { name: String },
    NotAnOperator { name: String },
    NotBanned { name: String },
    Opped { name: String, level: u8 },
    Deopped { name: String },
    Banned { name: String },
    Unbanned { name: String },
    /// The list could not be read or written, so nothing changed.
    NotSaved { error: String },
    /// A round command outside Play.
    NotPlaying,
    NotInPreGame,
    NotLive,
    /// `round_skip` in the pre-game.
    NothingToSkip,
    RoundStarted,
    RoundEnded,
    RoundSkipped,
    /// Only a dedicated server keeps a rotation.
    NoRotation,
    BadMapName { map: String },
    NoSuchMap { map: String },
    AlreadyListed { list: MapList, map: String },
    NotListed { list: MapList, map: String },
    /// `order` is the rotation's maps afterward, by name.
    Listed { list: MapList, map: String, order: Vec<String> },
    Unlisted { list: MapList, map: String, order: Vec<String> },
    NextMap { map: String },
}

/// A [`Reply`] on the machine that made or received it. `to` is the client it is owed to;
/// `None` is this machine's own player, which the console window logs.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct Answer {
    pub to: Option<PeerId>,
    pub reply: Reply,
}

impl Reply {
    pub fn is_refusal(&self) -> bool {
        !matches!(
            self,
            Reply::Killed { .. }
                | Reply::Set(_)
                | Reply::Kicked { .. }
                | Reply::Opped { .. }
                | Reply::Deopped { .. }
                | Reply::Banned { .. }
                | Reply::Unbanned { .. }
                | Reply::RoundStarted
                | Reply::RoundEnded
                | Reply::RoundSkipped
                | Reply::Listed { .. }
                | Reply::Unlisted { .. }
                | Reply::NextMap { .. }
        )
    }

    pub fn words(&self) -> String {
        match self {
            Reply::Invalid(error) => error.words(),
            Reply::HostOnly { command } => get!("console.replies.host_only", "command", command),
            Reply::Nobody => get!("console.replies.nobody"),
            Reply::NoPlayers => get!("console.replies.no_players"),
            Reply::TooFast => get!("console.replies.too_fast"),
            Reply::NoSuchPlayer { name } => get!("console.replies.no_such_player", "name", name),
            Reply::SeveralPlayers { name } => get!("console.replies.several_players", "name", name),
            Reply::NotAlive { name } => get!("console.replies.not_alive", "name", name),
            Reply::Killed { name } => get!("console.replies.killed", "name", name),
            Reply::Set(setting) => setting_words(setting),
            Reply::NotAClient { name } => get!("console.replies.not_a_client", "name", name),
            Reply::Kicked { name } => get!("console.replies.kicked", "name", name),
            Reply::NoLiveConfig => get!("console.replies.no_live_config"),
            Reply::NoName => get!("console.replies.no_name"),
            Reply::LevelTooHigh { level } => get!("console.replies.level_too_high", "level", level),
            Reply::Outranks { name } => get!("console.replies.outranks", "name", name),
            Reply::NotAnOperator { name } => get!("console.replies.not_an_operator", "name", name),
            Reply::NotBanned { name } => get!("console.replies.not_banned", "name", name),
            Reply::Opped { name, level } => get!("console.replies.opped", "name", name, "level", level),
            Reply::Deopped { name } => get!("console.replies.deopped", "name", name),
            Reply::Banned { name } => get!("console.replies.banned", "name", name),
            Reply::Unbanned { name } => get!("console.replies.unbanned", "name", name),
            Reply::NotSaved { error } => get!("console.replies.not_saved", "error", error),
            Reply::NotPlaying => get!("console.replies.not_playing"),
            Reply::NotInPreGame => get!("console.replies.not_in_pre_game"),
            Reply::NotLive => get!("console.replies.not_live"),
            Reply::NothingToSkip => get!("console.replies.nothing_to_skip"),
            Reply::RoundStarted => get!("console.replies.round_started"),
            Reply::RoundEnded => get!("console.replies.round_ended"),
            Reply::RoundSkipped => get!("console.replies.round_skipped"),
            Reply::NoRotation => get!("console.replies.no_rotation"),
            Reply::BadMapName { map } => get!("console.replies.bad_map_name", "map", map),
            Reply::NoSuchMap { map } => get!("console.replies.no_such_map", "map", map),
            Reply::AlreadyListed { list, map } => get!(format!("console.replies.already_listed_{}", list_key(*list)), "map", map),
            Reply::NotListed { list, map } => get!(format!("console.replies.not_listed_{}", list_key(*list)), "map", map),
            Reply::Listed { list, map, order } => {
                format!("{} {}", get!(format!("console.replies.listed_{}", list_key(*list)), "map", map), order_words(order))
            }
            Reply::Unlisted { list, map, order } => {
                format!("{} {}", get!(format!("console.replies.unlisted_{}", list_key(*list)), "map", map), order_words(order))
            }
            Reply::NextMap { map } => get!("console.replies.next_map", "map", map),
        }
    }
}

fn list_key(list: MapList) -> &'static str {
    match list {
        MapList::Allow => "allow",
        MapList::Deny => "deny",
    }
}

fn order_words(order: &[String]) -> String {
    match order.is_empty() {
        true => get!("console.replies.rotation_empty"),
        false => get!("console.replies.rotation", "maps", order.join(", ")),
    }
}

fn setting_words(setting: &Setting) -> String {
    let on_off = |on: bool, key: &str| match on {
        true => get!(format!("console.replies.set.{key}_on")),
        false => get!(format!("console.replies.set.{key}_off")),
    };
    match setting {
        Setting::BotsEnabled(on) => on_off(*on, "bots_enabled"),
        Setting::BotSkill(skill) => get!("console.replies.set.bot_skill", "skill", skill.name()),
        Setting::BotFill(on) => on_off(*on, "bot_fill"),
        Setting::BotOnlyMatches(on) => on_off(*on, "bot_only_matches"),
        Setting::ServerName(name) => get!("console.replies.set.server_name", "name", name),
        Setting::ServerMotd(motd) => get!("console.replies.set.server_motd", "motd", motd),
        Setting::Discoverable(on) => on_off(*on, "discoverable"),
        Setting::FragLimit(Some(frags)) => get!("console.replies.set.frag_limit", "frags", frags),
        Setting::FragLimit(None) => get!("console.replies.set.frag_limit_none"),
        Setting::TimeLimit(Some(seconds)) => get!("console.replies.set.time_limit", "time", time_text(f64::from(*seconds))),
        Setting::TimeLimit(None) => get!("console.replies.set.time_limit_none"),
        Setting::PreGameLength(seconds) => get!("console.replies.set.pre_game_length", "time", time_text(f64::from(*seconds))),
        Setting::PostGameLength(seconds) => get!("console.replies.set.post_game_length", "time", time_text(f64::from(*seconds))),
        Setting::BetweenRoundsLength(seconds) => get!("console.replies.set.between_rounds_length", "time", time_text(f64::from(*seconds))),
        Setting::RespawnTime(seconds) => get!("console.replies.set.respawn_time", "time", time_text(f64::from(*seconds))),
    }
}

/// Sent by a hosted server to its host's window.
#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SettingChanged(pub Setting);

/// Somebody a command can name: a person, here or connected, or a bot.
#[derive(Clone, Debug, PartialEq)]
struct Person {
    /// `None` for a client the server has not given an identity yet.
    id: Option<PlayerId>,
    /// Empty is unnamed, whom only `@me` reaches.
    name: String,
    /// Their settings name, which the lists and the ban check use; a blank one is dealt a
    /// scoreboard name in `name`, never here. Empty for a bot.
    account: String,
    /// Their link entity on the server; `None` for the player at this machine and for a bot.
    link: Option<Entity>,
    /// At this machine.
    local: bool,
    host: bool,
}

/// `person` is an index into the people. `level` is [`HOST_LEVEL`] for the host, an operator's
/// level, or `None` for anybody else.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sender {
    person: Option<usize>,
    level: Option<u8>,
}

impl Sender {
    fn commands(&self) -> bool {
        self.level.is_some()
    }

    /// Whether the sender may act on somebody at `level` (`None` is no operator).
    fn outranks(&self, level: Option<u8>) -> bool {
        match (self.level, level) {
            (Some(ours), Some(theirs)) => ours < theirs,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Deed {
    /// `quiet` says nothing if they turn out to have no living body.
    Kill { id: PlayerId, explode: bool, source: DamageSource, name: String, quiet: bool },
    Set(Setting),
    Kick { link: Entity, name: String },
    Op { name: String, level: u8 },
    Deop { name: String },
    /// `links`: every connected client of that name, to kick.
    Ban { name: String, reason: String, by_level: u8, links: Vec<Entity> },
    Unban { name: String },
    Round(RoundControl),
    Rotation(RotationEdit),
}

/// What a line's answer depends on besides the people and the lists.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Circumstances {
    /// `None` outside Play.
    phase: Option<MatchPhase>,
    /// A dedicated server, which keeps a rotation.
    rotation: bool,
}

/// The name as a connected person's settings spell it, else as typed, and every person whose
/// settings name it is.
fn named(people: &[Person], typed: &str) -> Result<(String, Vec<usize>), Reply> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(Reply::NoName);
    }
    let matching: Vec<usize> = (0..people.len())
        .filter(|&person| !people[person].account.trim().is_empty() && live_config::same_name(&people[person].account, typed))
        .collect();
    let name = matching.first().map_or_else(|| typed.to_owned(), |&person| people[person].account.trim().to_owned());
    Ok((name, matching))
}

/// By their settings name: a blank one, dealt a scoreboard name, is nobody's.
fn operator_level(person: &Person, lists: Option<&Lists>) -> Option<u8> {
    lists?.operators.level_of(&person.account).filter(|_| !person.account.trim().is_empty())
}

/// The operator and ban lists as read for one frame's lines.
#[derive(Default)]
struct Lists {
    operators: OperatorsFile,
    bans: BansFile,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    person: usize,
    /// By name or `@me`, not only through `@all`. Somebody only `@all` included gets no reply
    /// where the command does not apply to them.
    explicit: bool,
}

/// Each person once, in the order first given, and a refusal for each name that matches nobody
/// or several people.
fn targets(people: &[Person], sender: Sender, who: &[PlayerArg]) -> (Vec<Target>, Vec<Reply>) {
    let (mut found, mut refused): (Vec<Target>, Vec<Reply>) = default();
    let add = |found: &mut Vec<Target>, person: usize, explicit: bool| match found.iter_mut().find(|target| target.person == person) {
        Some(target) => target.explicit |= explicit,
        None => found.push(Target { person, explicit }),
    };
    for arg in who {
        match arg {
            PlayerArg::Me => match sender.person {
                Some(person) => add(&mut found, person, true),
                None => refused.push(Reply::Nobody),
            },
            PlayerArg::All => (0..people.len()).for_each(|person| add(&mut found, person, false)),
            PlayerArg::Named(name) => {
                let wanted = name.to_lowercase();
                let mut matching = (0..people.len()).filter(|&person| !people[person].name.is_empty() && people[person].name.to_lowercase() == wanted);
                match (matching.next(), matching.next()) {
                    (None, _) => refused.push(Reply::NoSuchPlayer { name: name.clone() }),
                    (Some(only), None) => add(&mut found, only, true),
                    (Some(_), Some(_)) => refused.push(Reply::SeveralPlayers { name: name.clone() }),
                }
            }
        }
    }
    (found, refused)
}

/// What a line asks for and what it is refused, an entry per player it names. Matched without a
/// catch-all arm, so a new command is a compile error here until it is answered.
/// `lists` is `None` where no lists are kept.
fn decide(invocation: &Invocation, sender: Sender, people: &[Person], lists: Option<&Lists>, now: Circumstances) -> Vec<Result<Deed, Reply>> {
    let command = invocation.command;
    let host_only = || Reply::HostOnly { command: command.name.to_owned() };
    if command.permission == Permission::Host && !sender.commands() {
        return vec![Err(host_only())];
    }
    let mut outcome: Vec<Result<Deed, Reply>> = match command.id {
        // Answered where it is typed.
        CommandId::Help => vec![Err(Reply::Invalid(ParseError::UnknownCommand { name: command.name.to_owned() }))],
        CommandId::Kill => {
            let (found, refused) = targets(people, sender, invocation.players("user"));
            let explode = invocation.choice("method") == KILL_BY_EXPLODING;
            let mut outcome: Vec<_> = refused.into_iter().map(Err).collect();
            for target in found {
                let person = &people[target.person];
                let own = sender.person == Some(target.person);
                if !own && !sender.commands() {
                    // Said once, however many others were named.
                    if !outcome.contains(&Err(host_only())) {
                        outcome.push(Err(host_only()));
                    }
                    continue;
                }
                match person.id {
                    // Their own doing costs them a frag, as the suicide key does; the host's does not.
                    Some(id) => {
                        let source = match own {
                            true => DamageSource::Player(id),
                            false => DamageSource::World,
                        };
                        outcome.push(Ok(Deed::Kill { id, explode, source, name: person.name.clone(), quiet: !target.explicit }));
                    }
                    None if target.explicit => outcome.push(Err(Reply::NotAlive { name: person.name.clone() })),
                    None => {}
                }
            }
            outcome
        }
        CommandId::BotsEnabled => vec![Ok(Deed::Set(Setting::BotsEnabled(invocation.bool("enabled"))))],
        CommandId::BotSkill => {
            let key = invocation.choice("skill");
            let skill = BotSkill::ALL.into_iter().find(|skill| skill.key() == key).expect("a bot skill choice that is no skill");
            vec![Ok(Deed::Set(Setting::BotSkill(skill)))]
        }
        CommandId::BotFill => vec![Ok(Deed::Set(Setting::BotFill(invocation.bool("enabled"))))],
        CommandId::BotOnlyMatches => vec![Ok(Deed::Set(Setting::BotOnlyMatches(invocation.bool("enabled"))))],
        CommandId::ServerName => vec![Ok(Deed::Set(Setting::ServerName(invocation.text("name").trim().to_owned())))],
        CommandId::ServerMotd => vec![Ok(Deed::Set(Setting::ServerMotd(invocation.text("motd").trim().to_owned())))],
        CommandId::Discoverable => vec![Ok(Deed::Set(Setting::Discoverable(invocation.bool("enabled"))))],
        CommandId::FragLimit => {
            let frags = invocation.int("frags");
            match u32::try_from(frags) {
                Ok(frags) => vec![Ok(Deed::Set(Setting::FragLimit((frags > 0).then_some(frags))))],
                Err(_) => {
                    let arg = &command.args[0];
                    vec![Err(Reply::Invalid(ParseError::BadValue { arg: arg.name.to_owned(), kind: get!("console.types.frags"), value: frags.to_string() }))]
                }
            }
        }
        CommandId::RoundTimeLimit => {
            let seconds = invocation.seconds("time") as f32;
            vec![Ok(Deed::Set(Setting::TimeLimit((seconds > 0.0).then_some(seconds))))]
        }
        CommandId::RoundPre => vec![Ok(Deed::Set(Setting::PreGameLength(invocation.seconds("time") as f32)))],
        CommandId::RoundPost => vec![Ok(Deed::Set(Setting::PostGameLength(invocation.seconds("time") as f32)))],
        CommandId::RoundTimeBetween => vec![Ok(Deed::Set(Setting::BetweenRoundsLength(invocation.seconds("time") as f32)))],
        CommandId::RespawnTime => vec![Ok(Deed::Set(Setting::RespawnTime(invocation.seconds("time") as f32)))],
        CommandId::RoundStart | CommandId::RoundEnd | CommandId::RoundSkip => vec![match (command.id, now.phase) {
            (_, None) => Err(Reply::NotPlaying),
            (CommandId::RoundStart, Some(MatchPhase::PreGame)) => Ok(Deed::Round(RoundControl::Start)),
            (CommandId::RoundStart, Some(_)) => Err(Reply::NotInPreGame),
            (CommandId::RoundEnd, Some(MatchPhase::Live)) => Ok(Deed::Round(RoundControl::End)),
            (CommandId::RoundEnd, Some(_)) => Err(Reply::NotLive),
            (_, Some(MatchPhase::PreGame)) => Err(Reply::NothingToSkip),
            (_, Some(_)) => Ok(Deed::Round(RoundControl::Skip)),
        }],
        CommandId::MapAllow | CommandId::MapDeny | CommandId::MapNext if !now.rotation => vec![Err(Reply::NoRotation)],
        CommandId::MapAllow | CommandId::MapDeny => {
            let list = if command.id == CommandId::MapAllow { MapList::Allow } else { MapList::Deny };
            let edit = RotationEdit::List { list, add: invocation.choice("action") == LIST_ADD, map: invocation.text("map").trim().to_owned() };
            vec![Ok(Deed::Rotation(edit))]
        }
        CommandId::MapNext => vec![Ok(Deed::Rotation(RotationEdit::Next { map: invocation.text("map").trim().to_owned() }))],
        CommandId::Kick => {
            let (found, refused) = targets(people, sender, invocation.players("user"));
            let mut outcome: Vec<_> = refused.into_iter().map(Err).collect();
            for target in found {
                let person = &people[target.person];
                match person.link {
                    Some(link) if !person.host => outcome.push(Ok(Deed::Kick { link, name: person.name.clone() })),
                    _ if target.explicit => outcome.push(Err(Reply::NotAClient { name: person.name.clone() })),
                    _ => {}
                }
            }
            outcome
        }
        CommandId::Op | CommandId::Deop | CommandId::Ban | CommandId::Unban => {
            let Some(lists) = lists else { return vec![Err(Reply::NoLiveConfig)] };
            let operators = &lists.operators;
            let (name, matching) = match named(people, invocation.text("user")) {
                Ok(found) => found,
                Err(refusal) => return vec![Err(refusal)],
            };
            let theirs = match matching.iter().any(|&person| people[person].host) {
                true => Some(HOST_LEVEL),
                false => operators.level_of(&name),
            };
            let outranked = !sender.outranks(theirs) && command.id != CommandId::Unban;
            vec![match command.id {
                _ if outranked => Err(Reply::Outranks { name }),
                CommandId::Op => {
                    let level: u8 = invocation.choice("level").parse().expect("an operator level that is no number");
                    match sender.outranks(Some(level)) {
                        true => Ok(Deed::Op { name, level }),
                        false => Err(Reply::LevelTooHigh { level }),
                    }
                }
                CommandId::Deop if theirs.is_none() => Err(Reply::NotAnOperator { name }),
                CommandId::Deop => Ok(Deed::Deop { name }),
                CommandId::Ban => {
                    let links = matching.iter().filter_map(|&person| people[person].link).collect();
                    let by_level = sender.level.expect("a host command from somebody with no level");
                    Ok(Deed::Ban { name, reason: invocation.text("reason").trim().to_owned(), by_level, links })
                }
                // Lifted only by the level that set the ban, or a higher one.
                _ => match lists.bans.lift_level(&name) {
                    None => Err(Reply::NotBanned { name }),
                    Some(needed) if sender.level.is_some_and(|ours| ours <= needed) => Ok(Deed::Unban { name }),
                    Some(_) => Err(Reply::Outranks { name }),
                },
            }]
        }
    };
    if outcome.is_empty() {
        outcome.push(Err(Reply::NoPlayers));
    }
    outcome
}

#[derive(SystemParam)]
struct People<'w, 's> {
    us: Option<Res<'w, OurIdentity>>,
    our_settings: Option<Res<'w, PlayerSettings>>,
    links: Query<'w, 's, (Entity, Option<&'static Identity>, Option<&'static ClientSettings>), (With<ClientOf>, With<Connected>, Without<Leaving>)>,
    standings: Query<'w, 's, &'static Standing>,
    #[cfg(not(target_arch = "wasm32"))]
    hosts: Query<'w, 's, (), With<crate::server::HostLink>>,
}

impl People<'_, '_> {
    fn is_host_link(&self, link: Entity) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.hosts.contains(link);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = link;
            false
        }
    }

    /// A standing's name where they have one, since a blank name is dealt one there.
    fn everyone(&self) -> Vec<Person> {
        let standing_name = |id: PlayerId| self.standings.iter().find(|standing| standing.id == id).map(|standing| standing.name.clone());
        let mut people = Vec::new();
        if let Some(us) = self.us.as_deref() {
            let name = standing_name(us.0.id).unwrap_or_else(|| self.our_settings.as_deref().map(|settings| settings.name.clone()).unwrap_or_default());
            let account = self.our_settings.as_deref().map(|settings| settings.name.clone()).unwrap_or_default();
            people.push(Person { id: Some(us.0.id), name, account, link: None, local: true, host: true });
        }
        for (link, who, settings) in &self.links {
            let id = who.map(|who| who.id);
            let name = id.and_then(standing_name).unwrap_or_else(|| settings.map(|settings| settings.0.name.clone()).unwrap_or_default());
            let account = settings.map(|settings| settings.0.name.clone()).unwrap_or_default();
            people.push(Person { id, name, account, link: Some(link), local: false, host: self.is_host_link(link) });
        }
        for standing in &self.standings {
            if !people.iter().any(|person| person.id == Some(standing.id)) {
                people.push(Person { id: Some(standing.id), name: standing.name.clone(), account: String::new(), link: None, local: false, host: false });
            }
        }
        people
    }
}

/// Lines from somebody the server has no link or player for are dropped.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn run_commands(
    mut commands: Commands,
    mut ours: MessageReader<ConsoleLine>,
    mut receivers: Query<(Entity, &mut MessageReceiver<ConsoleLine>, &RemoteId), (With<ClientOf>, Without<Leaving>)>,
    people: People,
    bodies: Query<(Entity, &PlayerId), (With<Player>, Without<Dying>)>,
    (mut settings, mut listing, mut changed): (Option<ResMut<RoundSettings>>, Option<ResMut<ServerListing>>, MessageWriter<SettingChanged>),
    live: Option<Res<LiveConfig>>,
    (phase, dedicated, mut controls, mut rotation): (Option<Res<State<MatchPhase>>>, Option<Res<Dedicated>>, MessageWriter<RoundControl>, MessageWriter<RotationRequest>),
    mut kicks: MessageWriter<Kick>,
    mut answers: MessageWriter<Answer>,
    time: Res<Time<Real>>,
    mut recent: Local<HashMap<Entity, Recent>>,
    mut warned: Local<(WarnOnce, WarnOnce)>,
) {
    let mut lines: Vec<(Option<(Entity, PeerId)>, String)> = ours.read().map(|line| (None, line.0.clone())).collect();
    let now = time.elapsed_secs();
    recent.retain(|link, _| receivers.contains(*link));
    for (link, mut receiver, remote) in &mut receivers {
        for line in receiver.receive().take(LINES_PER_FRAME) {
            let recent = recent.entry(link).or_default();
            if recent.may_send(now) {
                lines.push((Some((link, remote.0)), line.0));
            } else if !std::mem::replace(&mut recent.told, true) {
                answers.write(Answer { to: Some(remote.0), reply: Reply::TooFast });
            }
        }
    }
    if lines.is_empty() {
        return;
    }
    let everyone = people.everyone();
    let now = Circumstances { phase: phase.as_deref().map(|phase| *phase.get()), rotation: dedicated.is_some() };
    // Read once a frame that has lines, so an edit made by hand counts from the next line.
    let (warned_operators, warned_bans) = &mut *warned;
    let lists = live.as_deref().map(|live| Lists {
        operators: warned_operators.read(live.operators(), "Reading nobody as an operator").unwrap_or_default(),
        bans: warned_bans.read(live.bans(), "Reading nobody as banned").unwrap_or_default(),
    });
    for (from, line) in lines {
        let line: String = line.chars().take(LINE_LIMIT).collect();
        let person = match from {
            None => everyone.iter().position(|person| person.local),
            Some((link, _)) => everyone.iter().position(|person| person.link == Some(link)),
        };
        let host = from.is_none() || person.is_some_and(|index| everyone[index].host);
        let sender_level = match host {
            true => Some(HOST_LEVEL),
            false => person.and_then(|index| operator_level(&everyone[index], lists.as_ref())),
        };
        let who = Sender { person, level: sender_level };
        let outcome = match console::parse(&line) {
            Ok(None) => continue,
            Err(error) => vec![Err(Reply::Invalid(error))],
            Ok(Some(invocation)) => decide(&invocation, who, &everyone, lists.as_ref(), now),
        };
        let mut said = Vec::new();
        // Answered by the rotation, which writes its own reply.
        let mut passed_on = false;
        for deed in outcome {
            match deed {
                Err(refusal) => said.push(refusal),
                Ok(Deed::Kill { id, explode, source, name, quiet }) => match bodies.iter().find(|(_, body)| **body == id) {
                    Some((body, _)) => {
                        commands.entity(body).try_insert(Condemned { explode, source });
                        said.push(Reply::Killed { name });
                    }
                    None if quiet => {}
                    None => said.push(Reply::NotAlive { name }),
                },
                Ok(Deed::Set(setting)) => {
                    // Bot minds follow the skill in `bot::reroll_for_the_skill`.
                    let (mut round, mut shown) = (settings.as_deref().copied().unwrap_or_default(), listing.as_deref().cloned().unwrap_or_default());
                    setting.apply(&mut round, &mut shown);
                    match settings.as_mut() {
                        Some(settings) => {
                            settings.set_if_neq(round);
                        }
                        None => commands.insert_resource(round),
                    }
                    match listing.as_mut() {
                        Some(listing) => {
                            listing.set_if_neq(shown);
                        }
                        None => commands.insert_resource(shown),
                    }
                    changed.write(SettingChanged(setting.clone()));
                    said.push(Reply::Set(setting));
                }
                Ok(Deed::Kick { link, name }) => {
                    kicks.write(Kick { link, reason: KickReason::ByHost });
                    said.push(Reply::Kicked { name });
                }
                Ok(Deed::Round(control)) => {
                    controls.write(control);
                    said.push(match control {
                        RoundControl::Start => Reply::RoundStarted,
                        RoundControl::End => Reply::RoundEnded,
                        RoundControl::Skip => Reply::RoundSkipped,
                    });
                }
                Ok(Deed::Rotation(edit)) => {
                    rotation.write(RotationRequest { to: from.map(|(_, peer)| peer), edit });
                    passed_on = true;
                }
                Ok(deed @ (Deed::Op { .. } | Deed::Deop { .. } | Deed::Ban { .. } | Deed::Unban { .. })) => {
                    let Some(live) = live.as_deref() else {
                        said.push(Reply::NoLiveConfig);
                        continue;
                    };
                    said.push(change_the_lists(live, deed, &mut kicks));
                }
            }
        }
        let name = person.map_or("nobody known", |index| everyone[index].name.as_str());
        if passed_on {
            info!("Console line {line:?} from {name} passed to the map rotation");
            continue;
        }
        if said.is_empty() {
            said.push(Reply::NoPlayers);
        }
        match said.iter().all(Reply::is_refusal) {
            true => debug!("Console line {line:?} from {name} refused: {said:?}"),
            false => info!("Console line {line:?} from {name}: {said:?}"),
        }
        answers.write_batch(said.into_iter().map(|reply| Answer { to: from.map(|(_, peer)| peer), reply }));
    }
}

/// Written to the file before it answers, so a reply means the change is on disk.
fn change_the_lists(live: &LiveConfig, deed: Deed, kicks: &mut MessageWriter<Kick>) -> Reply {
    let saved = |result: Result<Reply, String>| result.unwrap_or_else(|error| Reply::NotSaved { error });
    match deed {
        Deed::Op { name, level } => saved(live.set_operator(&name, level).map(|()| Reply::Opped { name, level })),
        Deed::Deop { name } => saved(live.remove_operator(&name).map(|had| match had {
            true => Reply::Deopped { name },
            false => Reply::NotAnOperator { name },
        })),
        Deed::Ban { name, reason, by_level, links } => {
            let written = live.add_ban(&name, &Ban { reason: reason.clone(), until: Until::Forever, by_level: Some(by_level) });
            // The kick does not wait on the disk.
            for link in links {
                kicks.write(Kick { link, reason: KickReason::Banned { reason: reason.clone() } });
            }
            saved(written.map(|()| Reply::Banned { name }))
        }
        Deed::Unban { name } => saved(live.remove_bans(&name).map(|had| match had {
            true => Reply::Unbanned { name },
            false => Reply::NotBanned { name },
        })),
        Deed::Kill { .. } | Deed::Set(_) | Deed::Kick { .. } | Deed::Round(_) | Deed::Rotation(_) => unreachable!("not a change to the lists"),
    }
}

pub struct ConsolePlugin;

impl Plugin for ConsolePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.add_message::<ConsoleLine>()
            .add_message::<Answer>()
            .add_message::<Kick>()
            .add_message::<SettingChanged>()
            .add_message::<RoundControl>()
            .add_message::<RotationRequest>()
            .init_resource::<Time<Real>>()
            .add_systems(Update, run_commands.in_set(NetSystems::Authority));
    }
}

/// Added with the transport's plugins: it sends through Lightyear, which the game's tests lack.
pub struct ConsoleSyncPlugin;

impl Plugin for ConsoleSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);
        app.add_message::<ConsoleLine>().add_message::<Answer>().add_message::<SettingChanged>();
        app.register_message::<ConsoleLine>().add_direction(NetworkDirection::ClientToServer);
        app.register_message::<Reply>().add_direction(NetworkDirection::ServerToClient);
        // Registered on every build, since the protocol is hashed into the handshake.
        app.register_message::<SettingChanged>().add_direction(NetworkDirection::ServerToClient);
        app.add_systems(
            PreUpdate,
            take_settings_from_our_server.after(MessageSystems::Receive).run_if(crate::common::host_commands::is_the_hosts_window),
        );
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Update, tell_the_host_of_settings.after(run_commands).in_set(NetSystems::Authority));
        app.add_systems(Update, (send_our_lines.in_set(NetSystems::Client), send_the_answers.after(run_commands).in_set(NetSystems::Authority)));
        app.add_systems(PreUpdate, receive_replies.after(MessageSystems::Receive).in_set(NetSystems::Client));
    }
}

fn send_our_lines(mut ours: MessageReader<ConsoleLine>, mut clients: Query<&mut MessageSender<ConsoleLine>, (With<Client>, With<Connected>)>) {
    let typed: Vec<ConsoleLine> = ours.read().cloned().collect();
    for mut sender in &mut clients {
        for line in &typed {
            sender.send::<ControlChannel>(line.clone());
        }
    }
}

fn send_the_answers(
    mut answers: MessageReader<Answer>,
    server: Option<Single<&Endpoint, With<Server>>>,
    mut sender: crate::common::net_transport::ToClients,
) {
    let Some(server) = server else {
        answers.clear();
        return;
    };
    for answer in answers.read() {
        let Some(peer) = answer.to else { continue };
        if let Err(e) = sender.send::<_, ControlChannel>(&answer.reply, &server, &NetworkTarget::Single(peer)) {
            warn!("Could not answer a console line: {e}");
        }
    }
}

/// Only to the host's window: a remote client holds no Server tab.
#[cfg(not(target_arch = "wasm32"))]
fn tell_the_host_of_settings(
    mut changed: MessageReader<SettingChanged>,
    server: Option<Single<&Endpoint, With<Server>>>,
    hosts: Query<&RemoteId, With<crate::server::HostLink>>,
    mut sender: crate::common::net_transport::ToClients,
) {
    let (Some(server), Ok(host)) = (server, hosts.single()) else {
        changed.clear();
        return;
    };
    for setting in changed.read() {
        if let Err(e) = sender.send::<_, ControlChannel>(setting, &server, &NetworkTarget::Single(host.0)) {
            warn!("Could not tell the host's window of a changed setting: {e}");
        }
    }
}

/// The host's window applies what its server's console changed, so the Server tab shows it and
/// `RoundSettingsFilePlugin` saves it.
fn take_settings_from_our_server(
    mut receivers: Query<&mut MessageReceiver<SettingChanged>, With<Client>>,
    mut settings: ResMut<RoundSettings>,
    mut listing: ResMut<ServerListing>,
) {
    for mut receiver in &mut receivers {
        for SettingChanged(setting) in receiver.receive() {
            let (mut round, mut shown) = (*settings, listing.clone());
            setting.apply(&mut round, &mut shown);
            settings.set_if_neq(round);
            listing.set_if_neq(shown);
        }
    }
}

fn receive_replies(mut receivers: Query<&mut MessageReceiver<Reply>>, mut answers: MessageWriter<Answer>) {
    for mut receiver in &mut receivers {
        for reply in receiver.receive() {
            answers.write(Answer { to: None, reply });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: u64, name: &str) -> Person {
        Person { id: Some(PlayerId(id)), name: name.to_owned(), account: name.to_owned(), link: None, local: false, host: false }
    }

    /// The host at this machine, a client, a second client with the first's name in another
    /// case, and a bot.
    fn people(world: &mut World) -> (Vec<Person>, Entity) {
        let link = world.spawn_empty().id();
        let other = world.spawn_empty().id();
        let people = vec![
            Person { local: true, host: true, ..person(1, "Host") },
            Person { link: Some(link), ..person(2, "Ada Lovelace") },
            Person { link: Some(other), ..person(3, "Twin") },
            Person { link: Some(other), ..person(4, "twin") },
            person(5, "Bot"),
        ];
        (people, link)
    }

    const HOST: Sender = Sender { person: Some(0), level: Some(HOST_LEVEL) };
    const ADA: Sender = Sender { person: Some(1), level: None };

    fn ask(line: &str, sender: Sender, people: &[Person]) -> Vec<Result<Deed, Reply>> {
        ask_with(line, sender, people, &OperatorsFile::default())
    }

    fn ask_with(line: &str, sender: Sender, people: &[Person], operators: &OperatorsFile) -> Vec<Result<Deed, Reply>> {
        ask_lists(line, sender, people, &Lists { operators: operators.clone(), bans: BansFile::default() })
    }

    fn ask_lists(line: &str, sender: Sender, people: &[Person], lists: &Lists) -> Vec<Result<Deed, Reply>> {
        decide(&console::parse(line).unwrap().unwrap(), sender, people, Some(lists), Circumstances::default())
    }

    fn ask_in(line: &str, people: &[Person], now: Circumstances) -> Vec<Result<Deed, Reply>> {
        decide(&console::parse(line).unwrap().unwrap(), HOST, people, None, now)
    }

    fn banned(name: &str, by_level: Option<u8>) -> BansFile {
        BansFile {
            users: vec![live_config::BannedUser {
                name: name.into(),
                uuid: String::new(),
                bans: vec![Ban { reason: String::new(), until: Until::Forever, by_level }],
            }],
        }
    }

    fn operators(levels: &[(&str, u8)]) -> OperatorsFile {
        OperatorsFile {
            users: levels.iter().map(|(name, level)| live_config::Operator { name: (*name).into(), uuid: String::new(), level: *level }).collect(),
        }
    }

    fn kill(id: u64, name: &str, source: DamageSource) -> Result<Deed, Reply> {
        Ok(Deed::Kill { id: PlayerId(id), explode: false, source, name: name.into(), quiet: false })
    }

    /// Fails if a client may send more than [`BURST_LINES`] lines within [`BURST_SECONDS`], or is
    /// still refused once they have passed.
    #[test]
    fn a_burst_of_lines_is_cut_off_until_it_has_passed() {
        let mut recent = Recent::default();
        assert!((0..BURST_LINES).all(|_| recent.may_send(1.0)));
        assert!(!recent.may_send(1.0 + BURST_SECONDS - 0.1));
        assert!(recent.may_send(1.0 + BURST_SECONDS));
    }

    /// Fails if a client can kill anybody else, cannot kill itself by `@me` or by its own name,
    /// or the host's kill of somebody else is credited to its victim.
    #[test]
    fn anybody_kills_themself_and_only_the_host_kills_others() {
        let mut world = World::new();
        let (people, _) = people(&mut world);
        let own = |explode| vec![Ok(Deed::Kill { id: PlayerId(2), explode, source: DamageSource::Player(PlayerId(2)), name: "Ada Lovelace".into(), quiet: false })];
        let host_only = || Err(Reply::HostOnly { command: "kill".into() });
        assert_eq!(ask("kill @me", ADA, &people), own(false));
        assert_eq!(ask(r#"kill "ada lovelace" method:explode"#, ADA, &people), own(true));
        assert_eq!(ask("kill Host", ADA, &people), vec![host_only()]);
        assert_eq!(ask("kill Bot", ADA, &people), vec![host_only()]);
        assert_eq!(
            ask("kill method:explode user:bot", HOST, &people),
            vec![Ok(Deed::Kill { id: PlayerId(5), explode: true, source: DamageSource::World, name: "Bot".into(), quiet: false })],
        );
        assert_eq!(ask("kill Grace", HOST, &people), vec![Err(Reply::NoSuchPlayer { name: "Grace".into() })]);
        assert_eq!(ask("kill Twin", HOST, &people), vec![Err(Reply::SeveralPlayers { name: "Twin".into() })]);
        assert_eq!(ask("kill @me", Sender { person: None, level: None }, &people), vec![Err(Reply::Nobody)]);
    }

    /// Fails if a list loses an entry, names somebody twice, lets a client kill through it, or
    /// `@all` leaves somebody out.
    #[test]
    fn a_list_and_everybody_are_answered_player_by_player() {
        let mut world = World::new();
        let (people, link) = people(&mut world);
        assert_eq!(
            ask(r#"kill [bot, Grace, @me, "Ada Lovelace", BOT]"#, HOST, &people),
            vec![
                Err(Reply::NoSuchPlayer { name: "Grace".into() }),
                kill(5, "Bot", DamageSource::World),
                kill(1, "Host", DamageSource::Player(PlayerId(1))),
                kill(2, "Ada Lovelace", DamageSource::World),
            ],
        );
        assert_eq!(
            ask("kill [@me, Host, Bot]", ADA, &people),
            vec![kill(2, "Ada Lovelace", DamageSource::Player(PlayerId(2))), Err(Reply::HostOnly { command: "kill".into() })],
            "a client's list kills only itself, and is refused once",
        );
        let everybody = ask("kill @all", HOST, &people);
        assert_eq!(everybody.len(), people.len());
        assert!(everybody.iter().all(|deed| matches!(deed, Ok(Deed::Kill { quiet: true, .. }))), "{everybody:?}");
        assert!(matches!(ask("kill [@all, Bot]", HOST, &people).last(), Some(Ok(Deed::Kill { quiet: false, .. }))), "naming them too is not quiet");

        let kicked = ask("kick @all", HOST, &people);
        assert_eq!(kicked.len(), 3, "the host and the bot are passed over: {kicked:?}");
        assert_eq!(kicked[0], Ok(Deed::Kick { link, name: "Ada Lovelace".into() }));
        assert_eq!(ask("kick []", HOST, &people), vec![Err(Reply::NoPlayers)]);
        assert_eq!(ask("kick @all", HOST, &people[..1]), vec![Err(Reply::NoPlayers)]);
    }

    #[test]
    fn only_the_host_kicks_and_only_a_client_is_kicked() {
        let mut world = World::new();
        let (people, link) = people(&mut world);
        assert_eq!(ask(r#"kick "Ada Lovelace""#, HOST, &people), vec![Ok(Deed::Kick { link, name: "Ada Lovelace".into() })]);
        assert_eq!(ask("kick Host", ADA, &people), vec![Err(Reply::HostOnly { command: "kick".into() })]);
        assert_eq!(ask("kick @me", HOST, &people), vec![Err(Reply::NotAClient { name: "Host".into() })]);
        assert_eq!(ask("kick Bot", HOST, &people), vec![Err(Reply::NotAClient { name: "Bot".into() })]);

        // A hosted server's host is a link of its own, and is not kicked through it.
        let hosting = vec![Person { link: Some(link), host: true, ..person(1, "Host") }];
        assert_eq!(ask("kick Host", Sender { person: Some(0), level: Some(HOST_LEVEL) }, &hosting), vec![Err(Reply::NotAClient { name: "Host".into() })]);
    }

    /// Fails if an operator of any level cannot use a host command.
    #[test]
    fn an_operator_may_do_what_the_host_may() {
        let mut world = World::new();
        let (people, link) = people(&mut world);
        let ada = Sender { person: Some(1), level: Some(3) };
        assert_eq!(ask("bot_skill hard", ada, &people), vec![Ok(Deed::Set(Setting::BotSkill(BotSkill::Hard)))]);
        assert_eq!(ask(r#"kick "ada lovelace""#, ada, &people), vec![Ok(Deed::Kick { link, name: "Ada Lovelace".into() })]);
        assert!(matches!(ask("kill Bot", ada, &people)[..], [Ok(Deed::Kill { .. })]));
    }

    /// Fails if anybody can give, take or ban at their own level or above, or the host cannot
    /// give level 1.
    #[test]
    fn levels_are_given_and_taken_only_below_your_own() {
        let mut world = World::new();
        let (people, link) = people(&mut world);
        let ops = operators(&[("Ada Lovelace", 2), ("Grace", 1), ("Linus", 3)]);
        let ada = Sender { person: Some(1), level: Some(2) };
        assert_eq!(ask_with("op Grace 1", HOST, &people, &ops), vec![Ok(Deed::Op { name: "Grace".into(), level: 1 })]);
        assert_eq!(ask_with("op Newcomer 3", ada, &people, &ops), vec![Ok(Deed::Op { name: "Newcomer".into(), level: 3 })]);
        assert_eq!(ask_with("op Newcomer 2", ada, &people, &ops), vec![Err(Reply::LevelTooHigh { level: 2 })]);
        assert_eq!(ask_with("op linus 1", ada, &people, &ops), vec![Err(Reply::LevelTooHigh { level: 1 })]);
        assert_eq!(ask_with("deop Linus", ada, &people, &ops), vec![Ok(Deed::Deop { name: "Linus".into() })]);
        assert_eq!(ask_with("deop Grace", ada, &people, &ops), vec![Err(Reply::Outranks { name: "Grace".into() })]);
        assert_eq!(ask_with(r#"deop "Ada Lovelace""#, ada, &people, &ops), vec![Err(Reply::Outranks { name: "Ada Lovelace".into() })]);
        assert_eq!(ask_with("deop Nobody", ada, &people, &ops), vec![Err(Reply::NotAnOperator { name: "Nobody".into() })]);
        assert_eq!(ask_with("op Bot 3", Sender { person: Some(4), level: Some(3) }, &people, &ops), vec![Err(Reply::LevelTooHigh { level: 3 })]);
        assert_eq!(ask_with("ban Host", ada, &people, &ops), vec![Err(Reply::Outranks { name: "Host".into() })]);
        assert_eq!(
            ask_with(r#"ban "ada lovelace" "Too good""#, HOST, &people, &ops),
            vec![Ok(Deed::Ban { name: "Ada Lovelace".into(), reason: "Too good".into(), by_level: HOST_LEVEL, links: vec![link] })],
        );
        let lists = |bans| Lists { operators: OperatorsFile::default(), bans };
        let three = Sender { person: Some(1), level: Some(3) };
        assert_eq!(ask_lists("unban Grace", three, &people, &lists(banned("grace", Some(3)))), vec![Ok(Deed::Unban { name: "Grace".into() })]);
        assert_eq!(ask_lists("unban Grace", three, &people, &lists(banned("grace", Some(HOST_LEVEL)))), vec![Err(Reply::Outranks { name: "Grace".into() })]);
        assert_eq!(ask_lists("unban Grace", three, &people, &lists(banned("grace", None))), vec![Err(Reply::Outranks { name: "Grace".into() })]);
        assert_eq!(ask_lists("unban Grace", HOST, &people, &lists(banned("grace", None))), vec![Ok(Deed::Unban { name: "Grace".into() })]);
        assert_eq!(ask_lists("unban Grace", HOST, &people, &lists(BansFile::default())), vec![Err(Reply::NotBanned { name: "Grace".into() })]);
        assert_eq!(ask_with("ban \"\"", HOST, &people, &ops), vec![Err(Reply::NoName)]);
        assert_eq!(decide(&console::parse("ban Ada").unwrap().unwrap(), HOST, &people, None, Circumstances::default()), vec![Err(Reply::NoLiveConfig)]);
    }

    /// Fails if a blank-named client's dealt scoreboard name lends them an operator's level or
    /// is what a ban of them writes.
    #[test]
    fn the_lists_know_people_by_their_settings_name() {
        let mut world = World::new();
        let link = world.spawn_empty().id();
        let people = vec![
            Person { local: true, host: true, ..person(1, "Host") },
            Person { link: Some(link), account: String::new(), ..person(2, "Grackle") },
        ];
        let lists = Lists { operators: operators(&[("Grackle", 1)]), bans: BansFile::default() };
        assert_eq!(operator_level(&people[1], Some(&lists)), None, "a dealt name lent an operator's level");
        assert_eq!(operator_level(&Person { account: "grackle".into(), ..people[1].clone() }, Some(&lists)), Some(1));
        assert_eq!(
            ask("ban Grackle", HOST, &people),
            vec![Ok(Deed::Ban { name: "Grackle".into(), reason: String::new(), by_level: HOST_LEVEL, links: vec![] })],
            "the blank-named client was kicked under a name it does not connect with",
        );
    }

    /// Fails if a ban is not on disk before its reply, or does not kick who it names.
    #[test]
    fn a_ban_writes_the_list_and_kicks_with_its_reason() {
        let dir = std::env::temp_dir().join(format!("grackle_console_ban_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new();
        app.add_plugins(ConsolePlugin);
        app.insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: default(), color: 0, class: None }));
        app.insert_resource(LiveConfig { dir: dir.clone() });
        app.world_mut().write_message(ConsoleLine(r#"ban Mallory "Spawn camping""#.into()));
        app.world_mut().write_message(ConsoleLine("op Ada 1".into()));
        app.update();

        let said: Vec<Reply> = app.world_mut().resource_mut::<Messages<Answer>>().drain().map(|answer| answer.reply).collect();
        assert_eq!(said, vec![Reply::Banned { name: "Mallory".into() }, Reply::Opped { name: "Ada".into(), level: 1 }]);
        let live = LiveConfig { dir: dir.clone() };
        assert_eq!(live.bans().unwrap().ban_of("mallory", live_config::now()).map(|ban| ban.reason.clone()), Some("Spawn camping".into()));
        assert_eq!(live.operators().unwrap().level_of("ada"), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Fails if a setting command is read as another setting, takes a bool it should refuse, or is
    /// open to somebody who is not the host.
    #[test]
    fn only_the_host_changes_the_server_settings() {
        let mut world = World::new();
        let (people, _) = people(&mut world);
        let set = |setting| vec![Ok(Deed::Set(setting))];
        assert_eq!(ask("bot_skill hard", HOST, &people), set(Setting::BotSkill(BotSkill::Hard)));
        assert_eq!(ask("bs skill:Varied", HOST, &people), set(Setting::BotSkill(BotSkill::Varied)));
        assert_eq!(ask("bots_enabled off", HOST, &people), set(Setting::BotsEnabled(false)));
        assert_eq!(ask("bot_fill TRUE", HOST, &people), set(Setting::BotFill(true)));
        assert_eq!(ask("bot_only_matches enabled:1", HOST, &people), set(Setting::BotOnlyMatches(true)));
        assert_eq!(ask(r#"server_name " Canyon WIP ""#, HOST, &people), set(Setting::ServerName("Canyon WIP".into())));
        assert_eq!(ask("server_motd \"Bots only\"", HOST, &people), set(Setting::ServerMotd("Bots only".into())));
        assert_eq!(ask("bot_fill on", ADA, &people), vec![Err(Reply::HostOnly { command: "bot_fill".into() })]);
        assert!(matches!(console::parse("bot_fill maybe"), Err(ParseError::BadValue { .. })));
    }

    /// Fails if a limit of zero is not read as no limit, a time is not read into seconds, or a
    /// negative frag limit is taken.
    #[test]
    fn limits_and_times_set_the_round_settings() {
        let mut world = World::new();
        let (people, _) = people(&mut world);
        let set = |setting| vec![Ok(Deed::Set(setting))];
        assert_eq!(ask("frag_limit 30", HOST, &people), set(Setting::FragLimit(Some(30))));
        assert_eq!(ask("frag_limit 0", HOST, &people), set(Setting::FragLimit(None)));
        assert!(matches!(ask("frag_limit -2", HOST, &people)[..], [Err(Reply::Invalid(ParseError::BadValue { .. }))]));
        assert_eq!(ask("round_time_limit 10m", HOST, &people), set(Setting::TimeLimit(Some(600.0))));
        assert_eq!(ask("round_time_limit 0s", HOST, &people), set(Setting::TimeLimit(None)));
        assert_eq!(ask("round_pre 1m30s", HOST, &people), set(Setting::PreGameLength(90.0)));
        assert_eq!(ask("round_post 20s", HOST, &people), set(Setting::PostGameLength(20.0)));
        assert_eq!(ask("round_time_between 1h2m3s", HOST, &people), set(Setting::BetweenRoundsLength(3723.0)));
        assert_eq!(ask("respawn_time 1.5s", HOST, &people), set(Setting::RespawnTime(1.5)));
        assert_eq!(ask("discoverable disabled", HOST, &people), set(Setting::Discoverable(false)));
        assert!(matches!(console::parse("round_pre 90"), Err(ParseError::BadValue { .. })), "a bare number is not a time");
        assert_eq!(ask("respawn_time 5s", ADA, &people), vec![Err(Reply::HostOnly { command: "respawn_time".into() })]);
    }

    /// Fails if a round command is taken in a phase it does not apply to, or outside Play.
    #[test]
    fn round_commands_answer_for_the_phase() {
        let mut world = World::new();
        let (people, _) = people(&mut world);
        let at = |phase| Circumstances { phase: Some(phase), rotation: false };
        assert_eq!(ask_in("round_start", &people, at(MatchPhase::PreGame)), vec![Ok(Deed::Round(RoundControl::Start))]);
        assert_eq!(ask_in("round_start", &people, at(MatchPhase::Live)), vec![Err(Reply::NotInPreGame)]);
        assert_eq!(ask_in("round_end", &people, at(MatchPhase::Live)), vec![Ok(Deed::Round(RoundControl::End))]);
        assert_eq!(ask_in("round_end", &people, at(MatchPhase::PostGame)), vec![Err(Reply::NotLive)]);
        for phase in [MatchPhase::Live, MatchPhase::PostGame, MatchPhase::BetweenRounds] {
            assert_eq!(ask_in("round_skip", &people, at(phase)), vec![Ok(Deed::Round(RoundControl::Skip))], "{phase:?}");
        }
        assert_eq!(ask_in("round_skip", &people, at(MatchPhase::PreGame)), vec![Err(Reply::NothingToSkip)]);
        assert_eq!(ask_in("round_end", &people, Circumstances::default()), vec![Err(Reply::NotPlaying)]);
    }

    /// Fails if a map command is taken where there is no rotation, or `pack:name` is split into
    /// an argument.
    #[test]
    fn map_commands_go_to_the_rotation() {
        let mut world = World::new();
        let (people, _) = people(&mut world);
        let dedicated = Circumstances { phase: None, rotation: true };
        assert_eq!(
            ask_in("map_allow add default:arena", &people, dedicated),
            vec![Ok(Deed::Rotation(RotationEdit::List { list: MapList::Allow, add: true, map: "default:arena".into() }))],
        );
        assert_eq!(
            ask_in("map_deny remove cloister", &people, dedicated),
            vec![Ok(Deed::Rotation(RotationEdit::List { list: MapList::Deny, add: false, map: "cloister".into() }))],
        );
        assert_eq!(ask_in("map_next waterworks", &people, dedicated), vec![Ok(Deed::Rotation(RotationEdit::Next { map: "waterworks".into() }))]);
        assert_eq!(ask_in("map_next waterworks", &people, Circumstances::default()), vec![Err(Reply::NoRotation)]);
    }

    /// Fails if a setting command does not change the resources the Server tab edits, or is not
    /// passed on to be sent to the host's window.
    #[test]
    fn a_setting_command_changes_the_server_tabs_settings() {
        let mut app = App::new();
        app.add_plugins(ConsolePlugin);
        app.insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: default(), color: 0, class: None }));
        app.insert_resource(RoundSettings::default());
        app.insert_resource(ServerListing::default());
        app.world_mut().write_message(ConsoleLine("bot_fill on".into()));
        app.world_mut().write_message(ConsoleLine("server_motd hello".into()));
        app.update();

        assert!(app.world().resource::<RoundSettings>().bot_fill);
        assert_eq!(app.world().resource::<ServerListing>().motd, "hello");
        let changed: Vec<SettingChanged> = app.world_mut().resource_mut::<Messages<SettingChanged>>().drain().collect();
        assert_eq!(changed, vec![SettingChanged(Setting::BotFill(true)), SettingChanged(Setting::ServerMotd("hello".into()))]);
        let said: Vec<Reply> = app.world_mut().resource_mut::<Messages<Answer>>().drain().map(|answer| answer.reply).collect();
        assert_eq!(said, vec![Reply::Set(Setting::BotFill(true)), Reply::Set(Setting::ServerMotd("hello".into()))]);
    }

    /// Fails if `kill` does not mark the sender's own body, or marks somebody else's.
    #[test]
    fn a_kill_condemns_the_body_it_names() {
        let mut app = App::new();
        app.add_plugins(ConsolePlugin);
        app.insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: default(), color: 0, class: None }));
        let ours = app.world_mut().spawn((Player::default(), PlayerId(1))).id();
        let theirs = app.world_mut().spawn((Player::default(), PlayerId(2))).id();
        app.world_mut().write_message(ConsoleLine("kill @me method:explode".into()));
        app.update();

        assert_eq!(app.world().get::<Condemned>(ours), Some(&Condemned { explode: true, source: DamageSource::Player(PlayerId(1)) }));
        assert_eq!(app.world().get::<Condemned>(theirs), None);
    }

    /// Lightyear encodes with postcard, which cannot read an internally tagged enum back.
    #[test]
    fn a_reply_survives_the_wire_encoding() {
        let changed = SettingChanged(Setting::BotFill(true));
        assert_eq!(postcard::from_bytes::<SettingChanged>(&postcard::to_allocvec(&changed).unwrap()).unwrap(), changed);
        for reply in [
            Reply::Invalid(ParseError::BadValue { arg: "level".into(), kind: "easy|hard".into(), value: "x".into() }),
            Reply::Invalid(ParseError::TooManyValues { command: "kick".into(), most: 1 }),
            Reply::Set(Setting::BotSkill(BotSkill::Varied)),
            Reply::Set(Setting::ServerName("Canyon".into())),
            Reply::Set(Setting::TimeLimit(Some(90.5))),
            Reply::Set(Setting::FragLimit(None)),
            Reply::Listed { list: MapList::Deny, map: "default:arena".into(), order: vec!["cloister".into()] },
            Reply::RoundSkipped,
            Reply::Kicked { name: "Ada".into() },
            Reply::Opped { name: "Ada".into(), level: 2 },
            Reply::NotSaved { error: "disk full".into() },
            Reply::Nobody,
        ] {
            let bytes = postcard::to_allocvec(&reply).unwrap();
            assert_eq!(postcard::from_bytes::<Reply>(&bytes).unwrap(), reply);
        }
    }
}
