//! An external-stream Ghostty terminal for Herdrlet's native NSH frontends.
//! Mount one keyed component per attachment. Feed ordered output through
//! [GhosttyTerminalApi::write_bytes]. Forward input and replies separately.
#![forbid(unsafe_code)]

mod canvas;
mod images;
mod input;
#[cfg(target_os = "ios")]
mod ios;
mod pointer;
mod screen;
mod session;
#[cfg(test)]
mod tests;
mod tui;

use ghostty_vt::{
    error::Result,
    terminal::{Mode, ScrollViewport},
};
use nsh_core::{keymap::Modifiers, prelude::*};
use session::{Effect, Session};
use std::time::Duration;

#[cfg(any(target_os = "macos", target_os = "ios"))]
const FAMILY: &str = "Menlo";
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
const FAMILY: &str = "monospace";
const FONT_SIZE: f32 = 13.;
pub const LINE_HEIGHT: f32 = 18.;
pub const TUI_CELL_WIDTH: f32 = 8.;
/// NSH reserves the last column for its scrollbar once history appears.
/// Include this extra column in the view width even on a fresh attachment.
pub const TUI_SCROLLBAR_COLS: u16 = 1;

/// The host and the component must agree on the initial attach geometry.
pub fn cell_width(tui: bool) -> f32 {
    if tui {
        TUI_CELL_WIDTH
    } else {
        (measure_text(&format!("{FONT_SIZE}px {FAMILY}"), "0000000000").0 / 10.).max(1.)
    }
}

#[derive(Clone, Copy, PartialEq, Props)]
pub struct GhosttyTerminalProps {
    #[prop(default = false)]
    pub tui: Prop<bool>,
    #[prop(default = false)]
    pub clipboard_write: Prop<bool>,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub enum GhosttyTerminalEvent {
    #[args(bytes)]
    Input(Vec<u8>),
    #[args(bytes)]
    Reply(Vec<u8>),
    #[args(text)]
    ClipboardWrite(SharedString),
    #[args(cols, rows)]
    Resize(u32, u32),
    #[args(selected)]
    ContextMenu(bool),
    #[args(message)]
    Failure(SharedString),
}

#[derive(Clone, Copy)]
struct Widget {
    cx: Scope<GhosttyTerminalEvent>,
    session: Stored<Session>,
    width: f32,
    sink: ElementRef,
    cells: Option<ComponentRef<nsh_base::Terminal>>,
    tracking: Signal<bool>,
    revision: Signal<u64>,
    hold_timer: Stored<Option<Spawned<()>>>,
    grid: Stored<Option<(u16, u16)>>,
    focused: Signal<bool>,
    composition: Signal<Option<String>>,
    #[cfg(target_os = "ios")]
    touch: ios::Touch,
}

impl Widget {
    fn run<T>(self, f: impl FnOnce(&mut Session) -> Result<T>) -> Option<T> {
        match self.session.try_with(f)? {
            Ok(value) => Some(value),
            Err(error) => {
                self.cx
                    .emit(GhosttyTerminalEvent::Failure(error.to_string().into()));
                None
            }
        }
    }

    fn redraw(self) {
        self.session.with(|s| s.screen.invalidate());
        self.revision.update(|rev| *rev = rev.wrapping_add(1));
    }

    fn resize(self, cols: u16, rows: u16) {
        if self.grid.get() == Some((cols, rows)) {
            return;
        }
        let Some(events) = self.run(|s| {
            s.resize(cols, rows, self.width.round() as u32, LINE_HEIGHT as u32)?;
            Ok(s.effects())
        }) else {
            return;
        };
        self.grid.replace(Some((cols, rows)));
        self.redraw();
        self.cx
            .emit(GhosttyTerminalEvent::Resize(cols.into(), rows.into()));
        self.effects(events);
    }

    fn feed(self, bytes: &[u8]) {
        let events = self.session.with(|s| s.feed(bytes));
        self.effects(events);
        if self.cells.is_some() {
            let tracking = self.run(|s| s.vt.is_mouse_tracking()).unwrap_or(false);
            if tracking != self.tracking.get_untracked() {
                self.tracking.set(tracking);
            }
        } else {
            self.redraw();
        }
    }

    fn effects(self, events: Vec<Effect>) {
        let mut hold = None;
        for event in events {
            match event {
                Effect::Clipboard(text) => self
                    .cx
                    .emit(GhosttyTerminalEvent::ClipboardWrite(text.into())),
                Effect::Reply(bytes) => self.cx.emit(GhosttyTerminalEvent::Reply(bytes)),
                Effect::Hold(active) => hold = Some(active),
            }
        }
        // Only the final hold in this write needs a timer. Cancel the previous
        // deadline even if an end and a new start arrived in the same read.
        if let Some(active) = hold {
            if let Some(old) = self.hold_timer.replace(None) {
                old.cancel();
            }
            if active {
                let timer = set_timeout(Duration::from_secs(1), move || {
                    self.hold_timer.replace(None);
                    if self.run(|s| s.vt.mode(Mode::SYNC_OUTPUT)) != Some(true) {
                        return;
                    }
                    self.run(|s| {
                        s.vt.set_mode(Mode::SYNC_OUTPUT, false)?;
                        Ok(())
                    });
                    self.redraw();
                    if let Some(api) = self.cell_api() {
                        api.write_bytes(&[]);
                    }
                });
                self.hold_timer.replace(Some(timer));
            }
        }
    }

    fn cell_api(self) -> Option<std::rc::Rc<nsh_base::TerminalApi>> {
        self.cells?.api::<nsh_base::TerminalApi>()
    }

    fn input(self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.cx.emit(GhosttyTerminalEvent::Input(bytes));
        }
    }

    fn typed(self, bytes: Vec<u8>) {
        #[cfg(target_os = "ios")]
        if !bytes.is_empty() {
            self.dismiss_selection();
        }
        if bytes.is_empty() {
            return;
        }
        self.run(|s| {
            s.vt.scroll_viewport(ScrollViewport::Bottom);
            s.vt.set_selection(None)?;
            Ok(())
        });
        self.redraw();
        self.input(bytes);
    }
}

pub struct GhosttyTerminalApi(Widget);

impl GhosttyTerminalApi {
    pub fn write_bytes(&self, bytes: &[u8]) {
        if let Some(api) = self.0.cell_api() {
            api.write_bytes(bytes);
        } else {
            self.0.feed(bytes);
        }
    }

    pub fn send_key(&self, key: &str, code: &str, modifiers: Modifiers) {
        self.0
            .key(key, code, modifiers, ghostty_vt::key::Action::Press);
    }

    pub fn selection_text(&self) -> String {
        self.0.run(|s| s.selection_text()).unwrap_or_default()
    }

    pub fn paste(&self, text: String) {
        self.0.paste(text);
    }

    pub fn select_all(&self) {
        self.0.select_all();
    }

    pub fn scroll_to_top(&self) {
        self.0.scroll(ScrollViewport::Top);
    }
    pub fn scroll_to_bottom(&self) {
        self.0.scroll(ScrollViewport::Bottom);
    }

    pub fn search(&self, query: &str) -> usize {
        let matches = self.0.run(|s| s.search(query)).unwrap_or_default();
        self.0.redraw();
        matches
    }

    pub fn find(&self, earlier: bool) -> bool {
        let found = self.0.run(|s| s.find(earlier)).unwrap_or(false);
        self.0.redraw();
        found
    }
}

#[methods]
impl GhosttyTerminalApi {
    pub fn focus(&self) {
        if let Some(api) = self.0.cell_api() {
            api.focus();
        } else {
            self.0.sink.focus();
        }
    }
}

#[component(methods = GhosttyTerminalApi)]
pub fn GhosttyTerminal(
    props: GhosttyTerminalProps,
    cx: Scope<GhosttyTerminalEvent>,
) -> impl IntoElement {
    let tui = props.tui.get_untracked();
    let initial_dark = dark();
    let session = match Session::new(tui, props.clipboard_write.get_untracked(), initial_dark) {
        Ok(s) => s,
        Err(e) => {
            cx.emit(GhosttyTerminalEvent::Failure(e.to_string().into()));
            return text("Could not initialize Ghostty").into_element();
        }
    };
    let widget = Widget {
        cx,
        session: stored(session),
        width: cell_width(tui),
        sink: element_ref(),
        cells: tui.then(component_ref::<nsh_base::Terminal>),
        tracking: signal(false),
        revision: signal(0),
        hold_timer: stored(None),
        grid: stored(None),
        focused: signal(false),
        composition: signal(None),
        #[cfg(target_os = "ios")]
        touch: ios::Touch::new(),
    };
    cx.methods(GhosttyTerminalApi(widget));
    let previous = stored(initial_dark);
    effect(move || {
        let dark = dark();
        if previous.replace(dark) != dark {
            if let Some(Some(bytes)) = widget.run(|s| s.appearance(dark)) {
                cx.emit(GhosttyTerminalEvent::Reply(bytes));
            }
            widget.redraw();
        }
    });
    match widget.cells {
        Some(cells) => tui::view(widget, cells).into_element(),
        None => canvas::view(widget).into_element(),
    }
}
