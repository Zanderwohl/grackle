//! The developer console's egui window, in every mode: a log above a text field and a Send
//! button. Its key has no default binding. While it is open in Play the mouse is free
//! ([`MouseHeld::console`]).
//!
//! A line is parsed here first ([`crate::common::console::parse`]), so a mistyped one is refused
//! without a round trip and `help` is answered here; anything else goes to the authority as a
//! [`ConsoleLine`], whose [`Answer`] is logged when it arrives. The authority is this game while
//! solo and the server otherwise, the host's own window included; a line typed while a client is
//! not connected is refused here. Every change of role, connection and lost link is logged, so
//! the log says where each line went.
//!
//! Added in `launch.rs`, since it draws with egui.

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};

use crate::common::app_mode::AppMode;
use crate::common::console::{self, CommandId};
use crate::common::keybind::{Action, Actions};
use crate::common::net::NetRole;
use crate::common::net_transport::{LinkLoss, LinkLost, NetStatus};
use crate::game::console::{Answer, ConsoleLine, LINE_LIMIT};
use crate::game::pause_menu::{EscapeTaken, MouseHeld, TakeEscape};
use crate::get;

const LOG_LIMIT: usize = 500;
const RECALL_LIMIT: usize = 50;
const TEXT_SIZE: f32 = 13.0;
const DEFAULT_SIZE: [f32; 2] = [620.0, 340.0];
const WINDOW_ID: &str = "developer_console";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Typed,
    Answer,
    Refusal,
    /// A change of role or connection.
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    kind: Kind,
    text: String,
}

#[derive(Resource, Default, Debug)]
pub struct ConsoleWindow {
    pub open: bool,
    draft: String,
    /// Oldest first.
    log: Vec<Line>,
    /// Lines sent, oldest first, for the arrows.
    sent: Vec<String>,
    /// Which of `sent` the arrows have brought back.
    recalled: Option<usize>,
    /// Asked for after the field is next drawn.
    focus_next: bool,
}

impl ConsoleWindow {
    fn open(&mut self) {
        self.open = true;
        self.focus_next = true;
    }

    fn close(&mut self) {
        self.open = false;
        self.recalled = None;
    }

    fn say(&mut self, kind: Kind, text: String) {
        self.log.push(Line { kind, text });
        if self.log.len() > LOG_LIMIT {
            let over = self.log.len() - LOG_LIMIT;
            self.log.drain(..over);
        }
    }

    /// Logs what was typed and answers what can be answered here. Returns the line if the
    /// authority is to answer it.
    fn submit(&mut self) -> Option<ConsoleLine> {
        let typed = std::mem::take(&mut self.draft);
        let typed = typed.trim();
        self.recalled = None;
        if typed.is_empty() {
            return None;
        }
        if self.sent.last().map(String::as_str) != Some(typed) {
            self.sent.push(typed.to_owned());
            if self.sent.len() > RECALL_LIMIT {
                self.sent.remove(0);
            }
        }
        self.say(Kind::Typed, get!("console.typed", "line", typed));
        match console::parse(typed) {
            Ok(None) => None,
            Err(error) => {
                self.say(Kind::Refusal, error.words());
                None
            }
            Ok(Some(invocation)) if invocation.command.id == CommandId::Help => {
                match invocation.text("command") {
                    "" => self.say(Kind::Answer, console::table(console::COMMANDS)),
                    name => match console::find(console::COMMANDS, name) {
                        Some(command) => self.say(Kind::Answer, command.help()),
                        None => self.say(Kind::Refusal, console::ParseError::UnknownCommand { name: name.to_owned() }.words()),
                    },
                }
                None
            }
            Ok(Some(_)) => Some(ConsoleLine(typed.to_owned())),
        }
    }

    /// `back` is toward older lines. Past the newest, the field is emptied.
    fn recall(&mut self, back: bool) {
        let next = match (self.recalled, back) {
            (None, true) => self.sent.len().checked_sub(1),
            (None, false) => return,
            (Some(at), true) => Some(at.saturating_sub(1)),
            (Some(at), false) => Some(at + 1).filter(|&next| next < self.sent.len()),
        };
        self.recalled = next;
        self.draft = next.map(|at| self.sent[at].clone()).unwrap_or_default();
    }
}

pub struct ConsoleWindowPlugin;

impl Plugin for ConsoleWindowPlugin {
    fn build(&self, app: &mut App) {
        crate::common::keybind::ensure(app);
        app.init_resource::<ConsoleWindow>()
            .init_resource::<MouseHeld>()
            .init_resource::<EscapeTaken>()
            .add_message::<ConsoleLine>()
            .add_message::<Answer>()
            .add_message::<LinkLost>()
            .add_systems(Update, (toggle_the_console.in_set(TakeEscape), lend_the_mouse, log_the_link, log_the_replies).chain())
            .add_systems(EguiPrimaryContextPass, show_the_console);
    }
}

/// While the field has the keyboard no action fires, so [`show_the_console`] reads that
/// `Escape` from egui. Without the field's focus `Escape` closes the console only in Play; in an
/// editor that key belongs to the tools.
fn toggle_the_console(
    actions: Res<Actions>,
    mode: Option<Res<State<AppMode>>>,
    mut console: ResMut<ConsoleWindow>,
    mut taken: ResMut<EscapeTaken>,
) {
    let playing = mode.is_some_and(|mode| *mode.get() == AppMode::Play);
    if actions.just_pressed(Action::Console) {
        match console.open {
            true => console.close(),
            false => console.open(),
        }
    } else if console.open && playing && actions.just_pressed(Action::Pause) {
        console.close();
        taken.0 = true;
    }
}

fn lend_the_mouse(console: Res<ConsoleWindow>, mut held: ResMut<MouseHeld>) {
    if held.console != console.open {
        held.console = console.open;
    }
}

/// What the link was when last logged.
#[derive(Default)]
struct LinkSeen {
    role: Option<NetRole>,
    connected: bool,
}

fn log_the_link(
    role: Option<Res<NetRole>>,
    status: Option<Res<NetStatus>>,
    mut lost: MessageReader<LinkLost>,
    mut seen: Local<LinkSeen>,
    mut console: ResMut<ConsoleWindow>,
) {
    for lost in lost.read() {
        let what = match lost.loss {
            LinkLoss::Disconnected => get!("net.lost.disconnected"),
            LinkLoss::FailedToConnect => get!("net.lost.failed_to_connect"),
            LinkLoss::CouldNotHost => get!("net.lost.could_not_host"),
        };
        console.say(Kind::Link, get!("console.link.lost", "what", what, "reason", lost.message));
    }
    let role = role.as_deref().cloned().unwrap_or_default();
    let first = seen.role.is_none();
    if seen.role.as_ref() != Some(&role) {
        seen.role = Some(role.clone());
        seen.connected = false;
        if !(first && role == NetRole::Solo) {
            console.say(Kind::Link, role_line(&role));
        }
    }
    let connected = status.is_some_and(|status| *status == NetStatus::Connected);
    if connected != seen.connected {
        seen.connected = connected;
        if let (true, Some(line)) = (connected, connected_line(&role)) {
            console.say(Kind::Link, line);
        }
    }
}

fn role_line(role: &NetRole) -> String {
    match role {
        NetRole::Solo => get!("console.link.solo"),
        #[cfg(not(target_arch = "wasm32"))]
        NetRole::Host { port } => get!("console.link.hosting", "port", port),
        #[cfg(not(target_arch = "wasm32"))]
        NetRole::Listen { port } => get!("console.link.hosting", "port", port),
        NetRole::Client { host, port } => get!("console.link.connecting", "host", host, "port", port),
    }
}

/// `None` except for a client of somebody else's server; the host's own link is not logged.
fn connected_line(role: &NetRole) -> Option<String> {
    match role {
        NetRole::Client { host, port } => Some(get!("console.link.connected", "host", host, "port", port)),
        _ => None,
    }
}

/// Whether a line typed now reaches an authority: this game, or a server it is connected to.
fn reaches_an_authority(role: Option<&NetRole>, status: Option<&NetStatus>) -> bool {
    role.is_none_or(NetRole::is_authority) || status == Some(&NetStatus::Connected)
}

fn log_the_replies(mut answers: MessageReader<Answer>, mut console: ResMut<ConsoleWindow>) {
    for Answer { reply, .. } in answers.read().filter(|answer| answer.to.is_none()) {
        let kind = match reply.is_refusal() {
            true => Kind::Refusal,
            false => Kind::Answer,
        };
        console.say(kind, reply.words());
    }
}

/// Draws the window. Returns whether the draft was sent, and whether `Escape` was pressed in
/// the field or the window's close button was clicked.
fn show_the_window(ctx: &egui::Context, console: &mut ConsoleWindow) -> (bool, bool) {
    let (mut send, mut escaped) = (false, false);
    let mut open = true;
    let font = egui::FontId::monospace(TEXT_SIZE);
    egui::Window::new(get!("console.title"))
        .id(egui::Id::new(WINDOW_ID))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size(DEFAULT_SIZE)
        .show(ctx, |ui| {
        // The field's row is laid out first and the log takes what is left. Contents that ask
        // for more height than the window has grow it every frame.
        egui::Panel::bottom("developer_console_field").resizable(false).show_separator_line(false).show(ui, |ui| {
            ui.add_space(4.0);
            // A fixed height: a right-to-left layout otherwise takes all the height there is.
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                send |= ui.button(get!("console.send")).clicked();
                let field = ui.add(
                    egui::TextEdit::singleline(&mut console.draft).desired_width(ui.available_width()).char_limit(LINE_LIMIT).font(font.clone()),
                );
                send |= field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                // egui takes the focus off a field on `Escape`.
                escaped = (field.has_focus() || field.lost_focus()) && ui.input(|input| input.key_pressed(egui::Key::Escape));
                if field.has_focus() {
                    let (up, down) = ui.input(|input| (input.key_pressed(egui::Key::ArrowUp), input.key_pressed(egui::Key::ArrowDown)));
                    if up != down {
                        console.recall(up);
                    }
                }
                if std::mem::take(&mut console.focus_next) || send {
                    field.request_focus();
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                for line in &console.log {
                    let color = match line.kind {
                        Kind::Typed => ui.visuals().weak_text_color(),
                        Kind::Answer => ui.visuals().text_color(),
                        Kind::Refusal => ui.visuals().warn_fg_color,
                        Kind::Link => ui.visuals().hyperlink_color,
                    };
                    ui.label(egui::RichText::new(&line.text).font(font.clone()).color(color));
                }
            });
        });
    });
    (send, escaped || !open)
}

fn show_the_console(
    mut contexts: EguiContexts,
    mut console: ResMut<ConsoleWindow>,
    mut lines: MessageWriter<ConsoleLine>,
    role: Option<Res<NetRole>>,
    status: Option<Res<NetStatus>>,
) {
    if !console.open {
        return;
    }
    let ctx = match contexts.ctx_mut() {
        Ok(ctx) => ctx,
        Err(e) => {
            warn!("console_window::show_the_console: no egui context: {e}");
            return;
        }
    };
    let console = &mut *console;
    let (send, escaped) = show_the_window(ctx, console);
    if send && let Some(line) = console.submit() {
        match reaches_an_authority(role.as_deref(), status.as_deref()) {
            true => {
                lines.write(line);
            }
            false => console.say(Kind::Refusal, get!("console.not_connected")),
        }
    }
    if escaped {
        console.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(console: &mut ConsoleWindow, line: &str) -> Option<ConsoleLine> {
        console.draft = line.to_owned();
        console.submit()
    }

    /// Fails if `help` or a mistyped line is sent to the authority, or a command is not.
    #[test]
    fn help_and_mistakes_are_answered_here_and_commands_are_sent() {
        let mut console = ConsoleWindow::default();
        assert_eq!(typed(&mut console, "   "), None);
        assert!(console.log.is_empty());

        assert_eq!(typed(&mut console, "help"), None);
        assert_eq!(console.log.last(), Some(&Line { kind: Kind::Answer, text: console::table(console::COMMANDS) }));
        assert_eq!(typed(&mut console, "? kick"), None);
        assert_eq!(console.log.last().map(|line| line.text.clone()), console::find(console::COMMANDS, "kick").map(|kick| kick.help()));
        assert_eq!(typed(&mut console, "help nothing"), None);
        assert_eq!(console.log.last().map(|line| line.kind), Some(Kind::Refusal));

        assert_eq!(typed(&mut console, "bot_level impossible"), None);
        assert_eq!(console.log.last().map(|line| line.kind), Some(Kind::Refusal));
        assert_eq!(typed(&mut console, "  kill @me "), Some(ConsoleLine("kill @me".into())));
        assert_eq!(console.log.last(), Some(&Line { kind: Kind::Typed, text: get!("console.typed", "line", "kill @me") }));
        assert!(console.draft.is_empty());
    }

    /// Fails if the window's contents ask for more height than it has, which grows it every
    /// frame, with a short log and with one longer than the window.
    #[test]
    fn the_window_keeps_its_height() {
        for lines in [0, 3, 200] {
            let ctx = egui::Context::default();
            let mut console = ConsoleWindow { open: true, ..default() };
            (0..lines).for_each(|n| console.say(Kind::Answer, format!("line {n}")));
            let input = || egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))), ..default() };
            let mut heights = Vec::new();
            for _ in 0..120 {
                let mut output = ctx.run_ui(input(), |ui| {
                    show_the_window(ui.ctx(), &mut console);
                });
                output.textures_delta.clear();
                heights.push(ctx.memory(|memory| memory.area_rect(egui::Id::new(WINDOW_ID))).expect("the window was not drawn").height());
            }
            let (settled, last) = (heights[10], heights[heights.len() - 1]);
            assert!((last - settled).abs() < 0.5, "with {lines} lines the window grew from {settled} to {last}");
            assert!(last < DEFAULT_SIZE[1] + 80.0, "with {lines} lines the window is {last} tall against a default of {}", DEFAULT_SIZE[1]);
        }
    }

    /// Fails if a role change, a connection or a lost link goes unlogged, or a solo start logs.
    #[test]
    fn the_log_says_where_lines_go() {
        let mut app = App::new();
        app.init_resource::<ConsoleWindow>().add_message::<LinkLost>().add_systems(Update, log_the_link);
        let kinds = |app: &App| app.world().resource::<ConsoleWindow>().log.iter().map(|line| line.text.clone()).collect::<Vec<_>>();
        app.insert_resource(NetRole::Solo).insert_resource(NetStatus::Offline);
        app.update();
        assert!(kinds(&app).is_empty(), "a solo start was logged");
        app.insert_resource(NetRole::Client { host: "example".into(), port: 27100 }).insert_resource(NetStatus::Connecting);
        app.update();
        app.insert_resource(NetStatus::Connected);
        app.update();
        app.world_mut().write_message(LinkLost { loss: LinkLoss::Disconnected, message: "Kicked".into() });
        app.insert_resource(NetRole::Solo).insert_resource(NetStatus::Offline);
        app.update();
        assert_eq!(
            kinds(&app),
            [
                get!("console.link.connecting", "host", "example", "port", 27100),
                get!("console.link.connected", "host", "example", "port", 27100),
                get!("console.link.lost", "what", get!("net.lost.disconnected"), "reason", "Kicked"),
                get!("console.link.solo"),
            ]
        );
        assert!(app.world().resource::<ConsoleWindow>().log.iter().all(|line| line.kind == Kind::Link));
    }

    #[test]
    fn a_line_reaches_an_authority_only_while_solo_or_connected() {
        let client = NetRole::Client { host: "example".into(), port: 1 };
        assert!(reaches_an_authority(Some(&NetRole::Solo), Some(&NetStatus::Offline)));
        assert!(reaches_an_authority(None, None));
        assert!(!reaches_an_authority(Some(&client), Some(&NetStatus::Connecting)));
        assert!(!reaches_an_authority(Some(&client), Some(&NetStatus::Failed("gone".into()))));
        assert!(reaches_an_authority(Some(&client), Some(&NetStatus::Connected)));
    }

    #[test]
    fn the_arrows_step_through_what_was_sent() {
        let mut console = ConsoleWindow::default();
        for line in ["kill @me", "help", "help"] {
            typed(&mut console, line);
        }
        assert_eq!(console.sent, ["kill @me", "help"], "a repeated line is kept once");
        console.recall(false);
        assert_eq!(console.draft, "");
        console.recall(true);
        assert_eq!(console.draft, "help");
        console.recall(true);
        console.recall(true);
        assert_eq!(console.draft, "kill @me");
        console.recall(false);
        assert_eq!(console.draft, "help");
        console.recall(false);
        assert_eq!((console.draft.as_str(), console.recalled), ("", None));
    }
}
