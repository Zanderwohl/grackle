use clap::{Arg, ArgAction, Command};

use std::path::PathBuf;

use crate::common::net::{parse_endpoint, NetRole};

pub struct EditorParams {
    /// `None` leaves it to the saved settings.
    pub lang: Option<String>,
    pub game_id: String,
    /// Defaults to `Solo`: laying out a room must not involve a socket.
    pub net: NetRole,
    pub start_playing: bool,
    /// `--editor`: the map editor rather than the main menu.
    pub start_editing: bool,
    pub start_animating: bool,
    /// `--character`: the character editor.
    pub start_characterizing: bool,
    pub start_modeling: bool,
    pub start_texturing: bool,
    pub start_arming: bool,
    pub start_translating: bool,
    /// `--profile N`, 1–9; `None` is the usual player.
    pub profile: Option<u8>,
    /// `--auth`: the home service for this run, over the packs' `auth.toml`.
    pub auth: Option<auth_token::AuthConfig>,
    /// `--offline`: no auth service is called this run, and the home service is inactive.
    pub offline: bool,
    /// `--map PATH`: the blueprint opened in place of the new-map template.
    pub map: Option<PathBuf>,
    /// `--server-config PATH`. Read by [`crate::common::round_settings::ServerConfig::resolve`], which falls back past a bad one.
    pub server_config: Option<PathBuf>,
    /// `--server-profile NAME`: `servers/NAME.toml` from the packs, saved to the user pack's copy.
    /// See [`crate::common::round_settings::ServerFiles`].
    pub server_profile: Option<String>,
    pub start_spectating: bool,
    /// `--rounds N`: quit once N rounds have ended.
    pub rounds: Option<u32>,
    /// `--class KEY`: everybody plays as this class.
    pub class: Option<crate::common::class::Class>,
    /// `--write-dir PATH`, else [`crate::common::write_dir::ENV`]: where `cache/`, `logs/` and
    /// `downloads/` go.
    pub write_dir: Option<PathBuf>,
}

impl EditorParams {
    /// Whether the command line said anything about what to open or play, which skips onboarding.
    /// `--lang`, `--game` and `--profile` do not: a fresh profile is what onboarding is for.
    pub fn chooses_where_to_start(&self) -> bool {
        self.start_playing
            || self.start_editing
            || self.start_animating
            || self.start_characterizing
            || self.start_modeling
            || self.start_texturing
            || self.start_arming
            || self.start_translating
            || self.map.is_some()
            || self.net != NetRole::Solo
            || self.server_config.is_some()
            || self.server_profile.is_some()
            || self.start_spectating
            || self.rounds.is_some()
            || self.class.is_some()
    }

    pub fn new() -> Result<Self, String> {
        #[cfg(target_arch = "wasm32")]
        return Self::from(["grackle", "--connect", "10.37.1.100:27120"]);
        #[cfg(not(target_arch = "wasm32"))]
        Self::from(std::env::args_os())
    }

    /// Split out from [`EditorParams::new`] so the grammar is testable.
    pub fn from<I, T>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let matches = Command::new("Grackle")
            .arg(
                Arg::new("lang")
                    .long("lang")
                    .short('l')
                    .help("Language file to use for editor UI, for this run. Without it, the one chosen in Settings.")
            )
            .arg(
                Arg::new("game_id")
                    .long("game")
                    .short('g')
                    .default_value("none")
                    .help("ID of game to launch with special tools.")
            )
            .args(serve_arg())
            // Lets a host start a round unattended, and is the only way to
            // drive the mode from a script.
            .arg(
                Arg::new("play")
                    .long("play")
                    .action(ArgAction::SetTrue)
                    .help("Start in Play rather than on the main menu.")
            )
            // Nothing reads the flag: any start flag skips onboarding and the main menu, landing
            // in `AppMode::default()`, the map editor.
            .arg(
                Arg::new("editor")
                    .long("editor")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["play", "prop", "anim", "character", "material", "weapon", "lang-editor"])
                    .help("Open the map editor rather than the main menu.")
            )
            .arg(
                Arg::new("prop")
                    .long("prop")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("play")
                    .help("Open the prop editor rather than the main menu.")
            )
            // Separate flags rather than one `--mode=`, so a mode you can start
            // in is stated with that mode rather than in a shared list.
            .arg(
                Arg::new("anim")
                    .long("anim")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("play")
                    .conflicts_with("prop")
                    .help("Open the animation editor rather than the main menu.")
            )
            .arg(
                Arg::new("character")
                    .long("character")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["play", "prop", "anim", "material", "weapon", "lang-editor"])
                    .help("Open the character editor rather than the main menu.")
            )
            .arg(
                Arg::new("material")
                    .long("material")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["play", "prop", "anim"])
                    .help("Open the material editor rather than the main menu.")
            )
            .arg(
                Arg::new("weapon")
                    .long("weapon")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["play", "prop", "anim", "material", "lang-editor"])
                    .help("Open the weapon editor rather than the main menu.")
            )
            .arg(
                Arg::new("lang-editor")
                    .long("lang-editor")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["play", "prop", "anim", "material"])
                    .help("Open the lang editor rather than the main menu.")
            )
            .arg(
                Arg::new("connect")
                    .long("connect")
                    .short('c')
                    .value_name("HOST[:PORT]")
                    .action(ArgAction::Set)
                    .help("Join a game somebody else is hosting.")
            )
            .arg(
                Arg::new("profile")
                    .long("profile")
                    .value_name("N")
                    .value_parser(clap::value_parser!(u8).range(1..=9))
                    .help("Play as profile N, 1-9, with its own name and settings.")
            )
            .arg(
                Arg::new("auth")
                    .long("auth")
                    .value_name("URL|inactive")
                    .help("The auth service to sign in to for this run, or inactive to play without accounts.")
            )
            .arg(
                Arg::new("offline")
                    .long("offline")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("auth")
                    .help("Play without accounts this run: call no auth service and keep the saved accounts as they are.")
            )
            .arg(
                Arg::new("map")
                    .long("map")
                    .short('m')
                    .value_name("PATH")
                    .value_parser(clap::value_parser!(PathBuf))
                    .help("Open this blueprint rather than a new map.")
            )
            .arg(
                Arg::new("server_config")
                    .long("server-config")
                    .value_name("PATH")
                    .value_parser(clap::value_parser!(PathBuf))
                    .conflicts_with("connect")
                    .help("Read the Server tab's settings, and bots to seat, from a TOML file.")
            )
            .arg(
                Arg::new("server_profile")
                    .long("server-profile")
                    .value_name("NAME")
                    .value_parser(|name: &str| {
                        if crate::common::round_settings::is_profile_name(name) {
                            Ok(name.to_owned())
                        } else {
                            Err("a profile is named by letters, digits, '-' and '_'".to_owned())
                        }
                    })
                    .conflicts_with_all(["connect", "server_config"])
                    .help("Run the server as profile NAME: servers/NAME.toml from the packs, with the Server tab saving to the user pack's copy.")
            )
            .arg(
                Arg::new("write_dir")
                    .long("write-dir")
                    .value_name("PATH")
                    .value_parser(clap::value_parser!(PathBuf))
                    .help("Put cache/, logs/ and downloads/ in this folder rather than the working directory. Without it, GRACKLE_WRITE_DIR.")
            )
            .arg(
                Arg::new("spectate")
                    .long("spectate")
                    .action(ArgAction::SetTrue)
                    .help("Spectate each round rather than choosing a team.")
            )
            .arg(
                Arg::new("class")
                    .long("class")
                    .value_name("KEY")
                    .help("Play every body as this class, by its key: the name of its body file under bodies/.")
            )
            .arg(
                Arg::new("rounds")
                    .long("rounds")
                    .value_name("N")
                    .value_parser(clap::value_parser!(u32).range(1..))
                    .help("Quit once N rounds have ended, each logged with its standings.")
            )
            .try_get_matches_from(args)
            // `--help` exits 0 on stdout rather than printing as a startup
            // error; everything else comes back as a string so it is testable.
            .map_err(|error| match error.kind() {
                clap::error::ErrorKind::DisplayHelp
                | clap::error::ErrorKind::DisplayVersion => error.exit(),
                _ => error.to_string(),
            })?;

        let lang = matches.get_one::<String>("lang").cloned();
        let game_id = matches.get_one::<String>("game_id").ok_or("invalid game_id")?;

        let net = match (serve_role(&matches)?, matches.get_one::<String>("connect")) {
            (Some(role), _) => role,
            (_, Some(endpoint)) => {
                let (host, port) = parse_endpoint(endpoint)?;
                NetRole::Client { host, port }
            }
            _ => NetRole::Solo,
        };

        // Checked here, as the config is: a map that will not open would start a round in nothing.
        let map = matches.get_one::<PathBuf>("map").cloned();
        if let Some(path) = &map {
            crate::editor::save::load(path).map_err(|error| format!("--map {}: {error}", path.display()))?;
        }

        let auth = match matches.get_one::<String>("auth") {
            Some(text) => Some(auth_token::AuthConfig::from_arg(text).map_err(|error| format!("--auth: {error}"))?),
            None => None,
        };

        let class = match matches.get_one::<String>("class") {
            // Declared: the command line is read before the packs' classes are.
            Some(key) => Some(crate::common::class::Class::declare(key).ok_or_else(|| format!("--class: {key:?} cannot name a class"))?),
            None => None,
        };


        Ok(Self {
            lang,
            game_id: game_id.to_owned(),
            net,
            start_playing: matches.get_flag("play"),
            start_editing: matches.get_flag("editor"),
            start_modeling: matches.get_flag("prop"),
            start_animating: matches.get_flag("anim"),
            start_characterizing: matches.get_flag("character"),
            start_texturing: matches.get_flag("material"),
            start_arming: matches.get_flag("weapon"),
            start_translating: matches.get_flag("lang-editor"),
            profile: matches.get_one::<u8>("profile").copied(),
            auth,
            offline: matches.get_flag("offline"),
            map,
            server_config: matches.get_one::<PathBuf>("server_config").cloned(),
            server_profile: matches.get_one::<String>("server_profile").cloned(),
            start_spectating: matches.get_flag("spectate"),
            rounds: matches.get_one::<u32>("rounds").copied(),
            class,
            write_dir: crate::common::write_dir::chosen(matches.get_one::<PathBuf>("write_dir").cloned()),
        })
    }
}

/// A listen server: the window still opens and the host plays. Native only, since a browser never
/// hosts; on wasm clap refuses `--serve` as an unknown argument.
fn serve_arg() -> Option<Arg> {
    #[cfg(not(target_arch = "wasm32"))]
    return Some(
        Arg::new("serve")
            .long("serve")
            .num_args(0..=1)
            .default_missing_value(crate::constants::DEFAULT_PORT_TEXT)
            .value_name("PORT")
            .conflicts_with("connect")
            .help("Host a game on PORT while playing locally."),
    );
    #[cfg(target_arch = "wasm32")]
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn serve_role(matches: &clap::ArgMatches) -> Result<Option<NetRole>, String> {
    let Some(port) = matches.get_one::<String>("serve") else { return Ok(None) };
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| format!("--serve wants a port, not {port:?}"))?;
    Ok(Some(NetRole::Host { port }))
}

#[cfg(target_arch = "wasm32")]
fn serve_role(_: &clap::ArgMatches) -> Result<Option<NetRole>, String> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::DEFAULT_PORT;

    fn parse(args: &[&str]) -> Result<EditorParams, String> {
        let mut argv = vec!["grackle"];
        argv.extend_from_slice(args);
        EditorParams::from(argv)
    }

    #[test]
    fn offline_conflicts_with_auth_and_does_not_choose_where_to_start() {
        let offline = parse(&["--offline"]).unwrap();
        assert!(offline.offline && offline.auth.is_none());
        assert!(!offline.chooses_where_to_start());
        assert!(!parse(&[]).unwrap().offline);
        assert!(parse(&["--offline", "--auth", "inactive"]).is_err());
        assert_eq!(parse(&["--auth", "inactive"]).unwrap().auth, Some(auth_token::AuthConfig::Inactive));
        assert!(parse(&["--auth", "http://example.com"]).is_err(), "http is for loopback only");
    }

    #[test]
    fn a_profile_is_one_to_nine_and_absent_by_default() {
        assert_eq!(parse(&[]).unwrap().profile, None);
        assert_eq!(parse(&["--profile", "3"]).unwrap().profile, Some(3));
        assert!(parse(&["--profile", "0"]).is_err());
        assert!(parse(&["--profile", "10"]).is_err());
    }

    #[test]
    fn a_server_profile_is_a_name_and_excludes_a_server_config() {
        assert_eq!(parse(&["--server-profile", "bot_arena"]).unwrap().server_profile.as_deref(), Some("bot_arena"));
        assert!(parse(&["--server-profile", "../player"]).is_err());
        assert!(parse(&["--server-profile", "duel", "--server-config", "x.toml"]).is_err());
        assert!(parse(&["--server-profile", "duel", "--connect", "example.net"]).is_err());
    }

    #[test]
    fn only_a_bare_launch_may_onboard() {
        for bare in [&[][..], &["--profile", "2"], &["--lang", "de-DE"]] {
            assert!(!parse(bare).unwrap().chooses_where_to_start(), "{bare:?}");
        }
        for chosen in [
            &["--play"][..],
            &["--editor"],
            &["--prop"],
            &["--anim"],
            &["--character"],
            &["--material"],
            &["--weapon"],
            &["--lang-editor"],
            &["--serve"],
            &["--connect", "example.net"],
            &["--map", "assets/default/blueprints/arena.gmb"],
            &["--spectate"],
            &["--rounds", "1"],
            &["--server-profile", "bot_arena"],
        ] {
            assert!(parse(chosen).unwrap().chooses_where_to_start(), "{chosen:?}");
        }
    }

    #[test]
    fn no_flags_is_a_closed_game() {
        assert_eq!(parse(&[]).unwrap().net, NetRole::Solo);
    }

    #[test]
    fn serve_alone_takes_the_default_port() {
        assert_eq!(parse(&["--serve"]).unwrap().net, NetRole::Host { port: DEFAULT_PORT });
    }

    #[test]
    fn serve_takes_a_port_when_given_one() {
        assert_eq!(parse(&["--serve", "27016"]).unwrap().net, NetRole::Host { port: 27016 });
    }

    #[test]
    fn connect_splits_host_from_port() {
        assert_eq!(
            parse(&["--connect", "example.net:27016"]).unwrap().net,
            NetRole::Client { host: "example.net".into(), port: 27016 }
        );
        assert_eq!(
            parse(&["--connect", "example.net"]).unwrap().net,
            NetRole::Client { host: "example.net".into(), port: DEFAULT_PORT }
        );
    }

    /// Silently preferring one would make the other flag appear to do nothing.
    #[test]
    fn serving_and_connecting_at_once_is_refused() {
        assert!(parse(&["--serve", "--connect", "example.net"]).is_err());
    }

    #[test]
    fn a_bad_port_is_refused_rather_than_defaulted() {
        assert!(parse(&["--serve", "0"]).is_err());
        assert!(parse(&["--serve", "http"]).is_err());
        assert!(parse(&["--connect", "example.net:0"]).is_err());
    }

    #[test]
    fn play_is_off_unless_asked_for() {
        assert!(!parse(&[]).unwrap().start_playing);
        assert!(parse(&["--play"]).unwrap().start_playing);
    }

    #[test]
    fn the_prop_editor_is_off_unless_asked_for() {
        assert!(!parse(&[]).unwrap().start_modeling);
        assert!(parse(&["--prop"]).unwrap().start_modeling);
        assert!(!parse(&[]).unwrap().start_animating);
        assert!(parse(&["--anim"]).unwrap().start_animating);
        assert!(!parse(&[]).unwrap().start_arming);
        assert!(parse(&["--weapon"]).unwrap().start_arming);
        assert!(!parse(&[]).unwrap().start_texturing);
        assert!(parse(&["--material"]).unwrap().start_texturing);
        assert!(!parse(&[]).unwrap().start_translating);
        assert!(parse(&["--lang-editor"]).unwrap().start_translating);
    }

    /// A process cannot open in two modes; silently picking one makes a flag
    /// appear to do nothing.
    #[test]
    fn playing_and_modeling_at_once_is_refused() {
        assert!(parse(&["--play", "--prop"]).is_err());
        assert!(parse(&["--play", "--anim"]).is_err());
        assert!(parse(&["--prop", "--anim"]).is_err());
        assert!(parse(&["--material", "--prop"]).is_err());
        assert!(parse(&["--material", "--play"]).is_err());
    }

    #[test]
    fn an_unattended_round_is_spelled_out_in_flags() {
        let arena = "assets/default/blueprints/arena.gmb";
        let params = parse(&["--play", "--map", arena, "--spectate", "--rounds", "2"]).unwrap();
        assert_eq!(params.map, Some(PathBuf::from(arena)));
        assert!(parse(&["--map", "assets/default/blueprints/no_such_map.gmb"]).is_err(), "a map that will not open was taken");
        assert!(params.start_spectating);
        assert_eq!(params.rounds, Some(2));
        assert!(parse(&["--rounds", "0"]).is_err());
        assert_eq!(parse(&["--class", "raptor"]).unwrap().class, Some(crate::common::class::Class::Raptor));
        assert!(parse(&["--class", "Not A Key"]).is_err(), "a key that cannot name a class was taken");
        let params = parse(&[]).unwrap();
        assert!(params.map.is_none() && params.server_config.is_none() && !params.start_spectating && params.rounds.is_none());
    }

    /// The shipped example has to parse, by path and as a profile, or the documented way to
    /// start a bot round fails.
    #[test]
    fn the_shipped_server_config_is_read() {
        use crate::common::round_settings::{ServerConfig, ServerFiles};
        for args in [&["--server-config", "assets/default/servers/bot_arena.toml"][..], &["--server-profile", "bot_arena"]] {
            let params = parse(args).unwrap();
            let files = ServerFiles::new(params.server_config, params.server_profile, &crate::common::lang::default_packs());
            let files = ServerFiles { saved: "no_such_user_file.toml".into(), ..files };
            let (config, problems) = ServerConfig::resolve(&files);
            assert!(config.bot_fill && problems.is_empty(), "{args:?}: {problems:?}");
        }
    }

    #[test]
    fn the_older_flags_survive() {
        let params = parse(&["--lang", "de-DE", "--game", "unlock"]).unwrap();
        assert_eq!(params.lang.as_deref(), Some("de-DE"));
        assert_eq!(params.game_id, "unlock");
    }
}
