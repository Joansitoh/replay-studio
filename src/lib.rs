//! Replay Studio: the replay editor, as a sandboxed Horizon mod.
//!
//! Recording, `.mcpr` files and playback stay in the game; the mod drives them through the replay
//! calls of `horizon-mod-api` and draws the editor on top. This version is its first step: a
//! screen (F8) with the recordings browser, record and stop, and the playback controls (pause,
//! seek, speed, close). The timeline, free camera and camera paths arrive in later steps.

mod view;

use mod_api::client::widgets::{Button, Outcome, WidgetId, Widgets};
use mod_api::{
    ClientHost, ClientTickPreEvent, Flow, Hooks, KeyConflictContext, KeyRegistration,
    RecordingError, RecordingInfo, Registrar, RegistrationContext, ReplayClosedEvent, ReplayError,
    ReplayOpenFailedEvent, ReplayOpenedEvent, ScreenKeyPressedPreEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent, ScreenRenderPostEvent,
};
use std::sync::Mutex;
use view::{Action, Input, Slot};

/// The mod's id: its screen, its settings folder and its key's line in the game's key file.
pub const ID: &str = "replay_studio";
/// The key that opens the studio, its id within the mod.
pub const KEY_OPEN: &str = "open";
pub const DEFAULT_KEY_OPEN: &str = "key.keyboard.f8";

/// The screen's widgets and what each one does, rebuilt when the buttons change.
#[derive(Default)]
struct Screen {
    widgets: Widgets,
    actions: Vec<(WidgetId, Action, [f32; 4])>,
}

impl Screen {
    /// Puts `slots` on the screen: in place when the same buttons sit in the same places (so
    /// focus and hover stay), else from scratch.
    fn show(&mut self, slots: Vec<Slot>) {
        let same = self.actions.len() == slots.len()
            && self
                .actions
                .iter()
                .zip(&slots)
                .all(|((_, action, rect), slot)| *action == slot.action && *rect == slot.rect);
        if !same {
            *self = Self::default();
        }
        for (i, slot) in slots.into_iter().enumerate() {
            if same {
                if let Some(button) = self.widgets.button_mut(self.actions[i].0) {
                    button.label = slot.label;
                    button.active = slot.active;
                }
            } else {
                let mut button = Button::new(slot.rect, slot.label);
                button.active = slot.active;
                let id = self.widgets.add_button(button);
                self.actions.push((id, slot.action, slot.rect));
            }
        }
    }

    fn action(&self, id: WidgetId) -> Option<Action> {
        self.actions
            .iter()
            .find(|(w, _, _)| *w == id)
            .map(|(_, a, _)| a.clone())
    }
}

/// What the mod keeps between hooks.
#[derive(Default)]
struct State {
    screen: Screen,
    recordings: Vec<RecordingInfo>,
    page: usize,
    /// Read the recordings folder again on the next client tick.
    refresh: bool,
    /// Presses waiting for the next client tick, whose host can act.
    pending: Vec<Action>,
    /// The `replay_open` request this mod is waiting on.
    request: u32,
    /// The last thing that went wrong, as a translation key.
    message: Option<&'static str>,
    /// Recordings a page holds on the screen as last drawn.
    rows: usize,
    /// Whether the last tick saw a recording being finalized.
    finalizing: bool,
}

#[derive(Default)]
struct ReplayStudio(Mutex<State>);

impl ReplayStudio {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `input` on the open screen's widgets and queues what a pressed button does.
    fn input(&self, host: &dyn ClientHost, input: impl FnOnce(&mut Widgets) -> Outcome) -> Flow {
        if host.mod_screen() != Some(ID) {
            return Flow::Continue;
        }
        let mut state = self.state();
        let outcome = input(&mut state.screen.widgets);
        if let Outcome::Pressed(id) = outcome
            && let Some(action) = state.screen.action(id)
        {
            state.pending.push(action);
        }
        if outcome.handled() {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// Does what a button asked, with the tick's host.
    fn act(&self, host: &mut dyn ClientHost, state: &mut State, action: Action) {
        let replay = host.replay_state();
        let result: Result<(), &'static str> = match action {
            Action::Record => host
                .recording_start(None)
                .map(drop)
                .map_err(recording_error),
            Action::Stop => host.recording_stop().map(drop).map_err(recording_error),
            Action::Open(id) => match host.replay_open(&id) {
                Ok(request) => {
                    state.request = request;
                    host.mod_screen_close(ID);
                    Ok(())
                }
                Err(e) => Err(replay_error(e)),
            },
            Action::PreviousPage => {
                state.page = state.page.saturating_sub(1);
                Ok(())
            }
            Action::NextPage => {
                let last = view::pages(state.recordings.len(), state.rows) - 1;
                state.page = (state.page + 1).min(last);
                Ok(())
            }
            Action::Refresh => {
                state.refresh = true;
                Ok(())
            }
            Action::OpenFolder => {
                if host.open_recordings_folder() {
                    Ok(())
                } else {
                    Err("replay_studio.error.folder")
                }
            }
            Action::Pause => host.replay_pause().map_err(replay_error),
            Action::Resume => host.replay_resume().map_err(replay_error),
            Action::Back | Action::Forward => match replay {
                Some(r) => {
                    let to =
                        view::seek_target(r.position_ms, r.duration_ms, action == Action::Forward);
                    host.replay_seek(to).map_err(replay_error)
                }
                None => Err(replay_error(ReplayError::NotOpen)),
            },
            Action::Slower | Action::Faster => {
                match replay.and_then(|r| view::step_speed(r.speed, action == Action::Faster)) {
                    Some(speed) => host.replay_set_speed(speed).map_err(replay_error),
                    None => Ok(()),
                }
            }
            Action::CloseReplay => host.replay_close().map_err(replay_error),
            Action::Done => {
                host.mod_screen_close(ID);
                Ok(())
            }
        };
        state.message = result.err();
    }
}

/// The message for a recorder refusal.
fn recording_error(e: RecordingError) -> &'static str {
    match e {
        RecordingError::AlreadyRecording => "replay_studio.error.already_recording",
        RecordingError::NotConnected => "replay_studio.error.not_connected",
        RecordingError::NotRecording => "replay_studio.error.not_recording",
        RecordingError::Finalizing => "replay_studio.recording.finalizing",
        _ => "replay_studio.error.disk",
    }
}

/// The message for a playback refusal or failed open.
fn replay_error(e: ReplayError) -> &'static str {
    match e {
        ReplayError::NotFound => "replay_studio.error.not_found",
        ReplayError::Unreadable => "replay_studio.error.unreadable",
        ReplayError::NotOpen => "replay_studio.error.not_open",
        ReplayError::BackwardSeek => "replay_studio.error.backward_seek",
        ReplayError::WorldBusy => "replay_studio.error.world_busy",
        ReplayError::Superseded => "replay_studio.error.superseded",
        _ => "replay_studio.error.unavailable",
    }
}

fn translated(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).unwrap_or_else(|| key.to_owned())
}

/// A line in the selected language, its placeholders filled.
fn line(host: &dyn ClientHost, (key, args): view::Line) -> String {
    view::fill(&translated(host, key), &args)
}

#[mod_api::horizon_mod]
impl Hooks for ReplayStudio {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_key_mapping(
            KeyRegistration::new(KEY_OPEN, DEFAULT_KEY_OPEN)
                .label("key.replay_studio.open")
                .context(KeyConflictContext::InGame),
        );
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        let mut state = self.state();
        if host.consume_click(ID, KEY_OPEN) && host.mod_screen_open(ID) {
            state.refresh = true;
            state.message = None;
        }
        // A finished recording appears in the folder once its archive is written.
        let finalizing = host.recording_status().finalizing;
        if state.finalizing && !finalizing {
            state.refresh = true;
        }
        state.finalizing = finalizing;
        for action in std::mem::take(&mut state.pending) {
            self.act(host, &mut state, action);
        }
        if state.refresh {
            state.refresh = false;
            state.recordings = host.recordings();
            state.page = state
                .page
                .min(view::pages(state.recordings.len(), state.rows) - 1);
        }
    }

    fn replay_opened(&self, _: &mut dyn ClientHost, event: &mut ReplayOpenedEvent<'_>) {
        let mut state = self.state();
        if event.request == state.request {
            state.request = 0;
        }
    }

    fn replay_open_failed(&self, _: &mut dyn ClientHost, event: &mut ReplayOpenFailedEvent<'_>) {
        let mut state = self.state();
        if event.request == state.request {
            state.request = 0;
            state.message = Some(replay_error(event.error));
        }
    }

    fn replay_closed(&self, _: &mut dyn ClientHost, _: &mut ReplayClosedEvent<'_>) {
        self.state().refresh = true;
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(ID) {
            return;
        }
        let [width, height] = event.draw.size();
        let replay = host.replay_state();
        let recording = host.recording_status();
        let mut state = self.state();
        state.rows = view::page_rows(height, replay.is_some());
        state.page = state
            .page
            .min(view::pages(state.recordings.len(), state.rows) - 1);
        let slots = view::slots(&Input {
            width,
            height,
            replay: replay.as_ref(),
            recording: &recording,
            recordings: &state.recordings,
            page: state.page,
        });
        state.screen.show(slots);

        let x = (width / 2.0 - 150.0).floor();
        event
            .draw
            .fill([x - 6.0, 14.0, 312.0, height - 28.0], 0xA000_0000);
        let title = translated(host, "replay_studio.title");
        let title_x = (width - event.draw.text_width(&title)) / 2.0;
        event.draw.text(&title, [title_x, 22.0], 0xFFFF_FFFF, true);
        let status = line(host, view::recording_line(&recording));
        event.draw.text(&status, [x, 46.0], 0xFFE0_E0E0, true);
        if let Some(r) = &replay {
            let clock = line(host, view::replay_line(r));
            event.draw.text(&clock, [x, 96.0], 0xFFE0_E0E0, true);
        }
        if state.recordings.is_empty() {
            let empty = translated(host, "replay_studio.empty");
            let y = view::list_top(replay.is_some()) + 6.0;
            event.draw.text(&empty, [x, y], 0xFFA0_A0A0, true);
        }
        if let Some(key) = state.message {
            let text = translated(host, key);
            event
                .draw
                .text(&text, [x, view::message_y(height)], 0xFFFF_6060, true);
        }
        // A refused label is not drawn; the buttons still take clicks.
        let _ = state
            .screen
            .widgets
            .draw(&mut *event.draw, host, event.screen.mouse);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        let (at, button, modifiers) = (event.screen.mouse, event.button, event.modifiers);
        self.input(host, |w| w.mouse_pressed(host, at, button, modifiers))
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        let button = event.button;
        self.input(host, |w| w.mouse_released(button))
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        // The open key closes the screen again.
        if host.mod_screen() == Some(ID)
            && host
                .mod_key(ID, KEY_OPEN)
                .is_some_and(|(key, _)| key == event.key)
        {
            self.state().pending.push(Action::Done);
            return Flow::Cancel;
        }
        let (key, modifiers) = (event.key, event.modifiers);
        self.input(host, |w| w.key_pressed(host, key, modifiers))
    }
}
