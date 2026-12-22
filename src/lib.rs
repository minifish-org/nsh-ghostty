//! An external-stream Ghostty terminal for Herdrlet's native NSH frontends.
//! Mount one keyed component per attachment. Feed ordered output through
//! [GhosttyTerminalApi::write_bytes]. Forward input and replies separately.
#![forbid(unsafe_code)]

mod canvas;
mod images;
mod input;
#[cfg(target_os = "ios")]
mod ios;
mod links;
mod pointer;
mod screen;
mod session;
#[cfg(test)]
mod tests;
mod tui;
pub use tui::TuiPalette;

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
pub const FONT_SIZE: f32 = 13.;
pub const LINE_HEIGHT: f32 = 18.;
pub const TUI_CELL_WIDTH: f32 = 8.;
/// NSH reserves the last column for its scrollbar once history appears.
/// Include this extra column in the view width even on a fresh attachment.
pub const TUI_SCROLLBAR_COLS: u16 = 1;

/// Fallback text (also the cursor) and background without host terminal tokens.
/// The display reported by a remote viewer must match the rendered palette.
pub const fn default_colors(dark: bool) -> (u32, u32) {
    if dark {
        (0xebf0f8, 0x161922)
    } else {
        (0x1b2331, 0xf8f9fb)
    }
}

/// The host and the component must agree on the initial attach geometry.
pub fn cell_width(tui: bool) -> f32 {
    CellMetrics::measure(tui, FONT_SIZE).width
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub font_size: f32,
    pub width: f32,
    pub height: f32,
}

// NSH Canvas takes the same CSS shorthand for measuring and drawing.
fn canvas_font(prefix: &str, size: f32, family: &str) -> String {
    let family = if family.trim().is_empty() {
        FAMILY
    } else {
        family
    };
    format!("{prefix}{size}px {family}")
}

impl CellMetrics {
    pub fn measure(tui: bool, font_size: f32) -> Self {
        Self::measure_with_family(tui, font_size, FAMILY)
    }

    /// Use the same monospaced family or fallback list as the Canvas view.
    /// Neither setting changes NSH's TUI cell grid.
    pub fn measure_with_family(tui: bool, font_size: f32, family: &str) -> Self {
        if tui {
            return Self {
                font_size: FONT_SIZE,
                width: TUI_CELL_WIDTH,
                height: LINE_HEIGHT,
            };
        }
        let width = measure_text(&canvas_font("", font_size, family), "0000000000").0 / 10.;
        Self {
            font_size,
            width: width.max(1.),
            height: (LINE_HEIGHT * font_size / FONT_SIZE).round().max(1.),
        }
    }

    pub fn pixels(self, scale: f32) -> [u32; 2] {
        [self.width, self.height].map(|n| (n * scale).round().max(1.) as u32)
    }
}

#[derive(Clone, Copy, PartialEq, Props)]
pub struct GhosttyTerminalProps {
    #[prop(default = false)]
    pub tui: Prop<bool>,
    #[prop(default = FONT_SIZE)]
    pub font_size: Prop<f32>,
    /// NSH Canvas family or fallback list. The first available face must be monospaced.
    #[prop(default = FAMILY.into())]
    pub font_family: Prop<SharedString>,
    /// Contrast floor for native text with one theme-dependent color.
    #[prop(default = 1.0)]
    pub minimum_contrast: Prop<f32>,
    #[prop(default = false)]
    pub option_as_alt: Prop<bool>,
    #[prop(default = false)]
    pub clipboard_write: Prop<bool>,
    /// The host reports focus and appearance out of band.
    #[prop(default = false)]
    pub external_reports: Prop<bool>,
    /// Only scroll, search and select locally. Never send automatic replies.
    #[prop(default = false)]
    pub read_only: Prop<bool>,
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
    #[args(uri)]
    OpenLink(SharedString),
    #[args(focused)]
    FocusChanged(bool),
    #[args(selected)]
    ContextMenu(bool),
    #[args(message)]
    Failure(SharedString),
}

#[derive(Clone, Copy)]
struct Widget {
    cx: Scope<GhosttyTerminalEvent>,
    session: Stored<Session>,
    font_family: Prop<SharedString>,
    metrics: Memo<CellMetrics>,
    pixel_cell: Stored<[u32; 2]>,
    sink: ElementRef,
    cells: Option<ComponentRef<nsh_base::Terminal>>,
    tracking: Signal<bool>,
    revision: Signal<u64>,
    hold_timer: Stored<Option<Spawned<()>>>,
    grid: Stored<Option<(u16, u16)>>,
    focused: Signal<bool>,
    external_reports: bool,
    minimum_contrast: Prop<f32>,
    read_only: Prop<bool>,
    option_as_alt: Prop<bool>,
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

    fn pixels_per_cell(self) -> [u32; 2] {
        let scale = if self.cells.is_some() {
            1.
        } else {
            nsh_core::element::desktop::window_state().map_or_else(pixel_ratio, |w| w.scale_factor)
        };
        self.metrics.get().pixels(scale)
    }

    fn resize(self, cols: u16, rows: u16) {
        let changed = self.grid.get() != Some((cols, rows));
        let pixels = self.pixels_per_cell();
        if !changed && self.pixel_cell.get() == pixels {
            return;
        }
        let Some(events) = self.run(|s| {
            s.resize(cols, rows, pixels[0], pixels[1])?;
            Ok(s.effects())
        }) else {
            return;
        };
        self.grid.replace(Some((cols, rows)));
        self.pixel_cell.replace(pixels);
        self.redraw();
        if changed {
            self.cx
                .emit(GhosttyTerminalEvent::Resize(cols.into(), rows.into()));
        }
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
                Effect::Clipboard(_) | Effect::Reply(_) if self.read_only.get_untracked() => {}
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
        if !bytes.is_empty() && !self.read_only.get_untracked() {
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
            s.gesture.reset(&s.vt);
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
        if self.0.read_only.get_untracked() {
            return;
        }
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
    let initial_tokens = tokens();
    let session = match Session::with_tokens(
        tui,
        props.clipboard_write.get_untracked(),
        initial_dark,
        &initial_tokens,
    ) {
        Ok(s) => s,
        Err(e) => {
            cx.emit(GhosttyTerminalEvent::Failure(e.to_string().into()));
            return text("Could not initialize Ghostty").into_element();
        }
    };
    let widget = Widget {
        cx,
        session: stored(session),
        font_family: props.font_family,
        metrics: computed(move || {
            CellMetrics::measure_with_family(tui, props.font_size.get(), &props.font_family.get())
        }),
        pixel_cell: stored([1, 1]),
        sink: element_ref(),
        cells: tui.then(component_ref::<nsh_base::Terminal>),
        tracking: signal(false),
        revision: signal(0),
        hold_timer: stored(None),
        grid: stored(None),
        focused: signal(false),
        external_reports: props.external_reports.get_untracked(),
        minimum_contrast: props.minimum_contrast,
        read_only: props.read_only,
        option_as_alt: props.option_as_alt,
        composition: signal(None),
        #[cfg(target_os = "ios")]
        touch: ios::Touch::new(),
    };
    cx.methods(GhosttyTerminalApi(widget));
    let previous = stored((initial_dark, initial_tokens));
    effect(move || {
        let dark = dark();
        let theme = tokens();
        let (was_dark, old) = previous.replace((dark, theme.clone()));
        if was_dark != dark || !std::sync::Arc::ptr_eq(&old, &theme) {
            if let Some(Some(bytes)) = widget.run(|s| s.appearance(dark, &theme))
                && was_dark != dark
                && !widget.external_reports
                && !widget.read_only.get_untracked()
            {
                cx.emit(GhosttyTerminalEvent::Reply(bytes));
            }
            widget.redraw();
            // Invalidate NSH's cached lines without feeding terminal input.
            if let Some(api) = widget.cell_api() {
                api.write_bytes(&[]);
            }
        }
    });
    match widget.cells {
        Some(cells) => tui::view(widget, cells).into_element(),
        None => canvas::view(widget).into_element(),
    }
}
