//! The developer console on screen, in egui, in every mode: what was typed and answered above a
//! text field and a Send button. The console key opens and closes it; it has no default binding.
//! `Enter` sends, `Escape` closes, and the up and down arrows bring back lines sent before. While
//! it is open in Play the mouse is free ([`MouseHeld::console`]).
//!
//! A line is read here first ([`crate::common::console::parse`]), so a mistyped one is refused
//! without a round trip and `help` is answered on the spot; anything else goes to the authority
//! as a [`ConsoleLine`], whose [`Answer`] is logged when it comes.
//!
//! Added in `launch.rs`, since it draws with egui.

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};

use crate::common::console::{self, CommandId};
use crate::common::keybind::{Action, Actions};
use crate::game::console::{Answer, ConsoleLine, LINE_LIMIT};
use crate::game::pause_menu::{EscapeTaken, MouseHeld, TakeEscape};
use crate::get;

const LOG_LIMIT: usize = 500;
const RECALL_LIMIT: usize = 50;
const TEXT_SIZE: f32 = 13.0;
const DEFAULT_SIZE: [f32; 2] = [620.0, 340.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Typed,
    Answer,
    Refusal,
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
            .add_systems(Update, (toggle_the_console.in_set(TakeEscape), lend_the_mouse, log_the_replies).chain())
            .add_systems(EguiPrimaryContextPass, show_the_console);
    }
}

/// While the field has the keyboard no action fires, so `Escape` reaches only egui, and
/// [`show_the_console`] answers it.
fn toggle_the_console(actions: Res<Actions>, mut console: ResMut<ConsoleWindow>, mut taken: ResMut<EscapeTaken>) {
    if actions.just_pressed(Action::Console) {
        match console.open {
            true => console.close(),
            false => console.open(),
        }
    } else if console.open && actions.just_pressed(Action::Pause) {
        console.close();
        taken.0 = true;
    }
}

fn lend_the_mouse(console: Res<ConsoleWindow>, mut held: ResMut<MouseHeld>) {
    if held.console != console.open {
        held.console = console.open;
    }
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

fn show_the_console(mut contexts: EguiContexts, mut console: ResMut<ConsoleWindow>, mut lines: MessageWriter<ConsoleLine>) {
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
    let mut send = false;
    let font = egui::FontId::monospace(TEXT_SIZE);
    egui::Window::new(get!("console.title")).id(egui::Id::new("developer_console")).collapsible(false).default_size(DEFAULT_SIZE).show(ctx, |ui| {
        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).max_height((ui.available_height() - row).max(0.0)).show(ui, |ui| {
            for line in &console.log {
                let color = match line.kind {
                    Kind::Typed => ui.visuals().weak_text_color(),
                    Kind::Answer => ui.visuals().text_color(),
                    Kind::Refusal => ui.visuals().warn_fg_color,
                };
                ui.label(egui::RichText::new(&line.text).font(font.clone()).color(color));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            send |= ui.button(get!("console.send")).clicked();
            let field = ui.add(
                egui::TextEdit::singleline(&mut console.draft).desired_width(ui.available_width()).char_limit(LINE_LIMIT).font(font.clone()),
            );
            send |= field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
    if send && let Some(line) = console.submit() {
        lines.write(line);
    }
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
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
