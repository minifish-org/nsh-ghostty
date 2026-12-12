use crate::{GhosttyTerminalEvent, LINE_HEIGHT, Session, Widget, input::modifiers};
use ghostty_vt::{
    error::Result,
    key,
    mouse::{self, Action, Button},
    screen::Screen,
    selection::gesture,
    terminal::{Mode, Point as GridPoint, PointCoordinate, ScrollViewport},
};
use nsh_core::{TouchPhase, keymap::Modifiers, prelude::*, time::now};
use std::time::Duration;

type Location = Point<Points>;

impl Session {
    pub fn report(
        &mut self,
        pos: mouse::Position,
        action: Action,
        button: Option<Button>,
        mods: Modifiers,
    ) -> Result<Vec<u8>> {
        let mut event = mouse::Event::new()?;
        event
            .set_action(action)
            .set_button(button)
            .set_position(pos)
            .set_mods(modifiers(mods));
        let mut bytes = Vec::new();
        self.mouse
            .set_options_from_terminal(&self.vt)
            .set_any_button_pressed(button == Some(Button::Left) && action != Action::Release)
            .encode_to_vec(&event, &mut bytes)?;
        Ok(bytes)
    }
}

impl Widget {
    pub fn scroll(self, to: ScrollViewport) {
        self.session.with(|s| s.vt.scroll_viewport(to));
        self.redraw();
    }

    pub fn select_all(self) {
        self.run(|s| {
            s.vt.set_selection(s.vt.select_all()?.as_ref())?;
            Ok(())
        });
        self.redraw();
    }

    pub fn cell(self, pos: Location) -> PointCoordinate {
        let (cols, rows) = self.grid.get().unwrap_or((1, 1));
        PointCoordinate {
            x: ((pos.x.0 / self.width) as u16).min(cols - 1),
            y: ((pos.y.0 / LINE_HEIGHT) as u32).min(u32::from(rows - 1)),
        }
    }

    fn pixels(self, pos: Location) -> mouse::Position {
        // The layout has fractional points, but the encoder uses integer pixels.
        let (cols, rows) = self.grid.get().unwrap_or((1, 1));
        mouse::Position {
            x: (pos.x.0 / self.width * self.width.round())
                .clamp(0., cols as f32 * self.width.round() - 1.),
            y: pos.y.0.clamp(0., rows as f32 * LINE_HEIGHT - 1.),
        }
    }

    pub fn mouse(self, pos: Location, action: Action, button: Option<Button>, mods: Modifiers) {
        if let Some(bytes) = self.run(|s| s.report(self.pixels(pos), action, button, mods)) {
            self.input(bytes);
        }
    }

    pub fn wheel(self, steps: i32, pos: Location, mods: Modifiers) {
        if steps == 0 {
            return;
        }
        let Some(bytes) = self.run(|s| {
            let count = steps.unsigned_abs().min(32) as usize;
            if s.vt.is_mouse_tracking()? && !mods.shift {
                let button = if steps < 0 {
                    Button::Four
                } else {
                    Button::Five
                };
                return Ok(s
                    .report(self.pixels(pos), Action::Press, Some(button), mods)?
                    .repeat(count));
            }
            if s.vt.active_screen()? == Screen::Alternate && s.vt.mode(Mode::ALT_SCROLL)? {
                let key = if steps < 0 { "ArrowUp" } else { "ArrowDown" };
                return Ok(s
                    .encode(key, key, Modifiers::default(), key::Action::Press)?
                    .repeat(count));
            }
            s.vt.scroll_viewport(ScrollViewport::Delta(steps as isize));
            Ok(Vec::new())
        }) else {
            return;
        };
        if bytes.is_empty() {
            self.redraw();
        } else {
            self.input(bytes);
        }
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Program,
    Selection,
    Scrollbar,
}

#[derive(Clone, Copy)]
pub struct Pointer {
    widget: Widget,
    active: Stored<Option<(Drag, Location)>>,
    start: nsh_core::time::Instant,
    fraction: Stored<f32>,
}

impl Pointer {
    pub fn new(widget: Widget) -> Self {
        Self {
            widget,
            active: stored(None),
            start: now(),
            fraction: stored(0.),
        }
    }

    pub fn wheel(self, e: &WheelEvent) {
        let delta = e.delta.points(px(LINE_HEIGHT)).y.0 / LINE_HEIGHT;
        if !delta.is_finite() {
            return;
        }
        let rest = self.fraction.get();
        let total = if delta * rest < 0. {
            delta
        } else {
            delta + rest
        };
        self.fraction.replace(total.fract());
        self.widget.wheel(total as i32, e.position, e.modifiers);
    }

    fn scrub(self, pos: Location) {
        let w = self.widget;
        if let Some(sb) = w.run(|s| s.vt.scrollbar()) {
            let y = pos.y.0 / LINE_HEIGHT / sb.len.max(1) as f32;
            w.scroll(ScrollViewport::Row(
                (y.clamp(0., 1.) * sb.total.saturating_sub(sb.len) as f32) as usize,
            ));
        }
    }

    pub fn down(self, e: &PressEvent) {
        let w = self.widget;
        #[cfg(target_os = "ios")]
        if w.touch.finger.get() {
            return;
        }
        w.sink.focus();
        let pos = e.position;
        let Some(owner) = w.run(|s| {
            let bar = s.vt.scrollbar()?;
            if bar.offset + bar.len < bar.total && pos.x.0 >= s.vt.cols()? as f32 * w.width - 6. {
                return Ok(Drag::Scrollbar);
            }
            if !e.modifiers.shift && s.vt.is_mouse_tracking()? {
                return Ok(Drag::Program);
            }
            let cell = s.vt.grid_ref(GridPoint::Viewport(w.cell(pos)))?;
            let pixel = w.pixels(pos);
            let selection = gesture::PressEvent::new()?
                .set_position(pixel.x.into(), pixel.y.into())?
                .set_time(now().saturating_duration_since(self.start))?
                .set_repeat_interval(Duration::from_millis(500))?
                .set_repeat_distance(w.width.into())?
                .apply(&mut s.gesture, &s.vt, cell)?;
            s.vt.set_selection(selection.as_ref())?;
            Ok(Drag::Selection)
        }) else {
            return;
        };
        let origin = point(e.page_position.x - pos.x, e.page_position.y - pos.y);
        self.active.replace(Some((owner, origin)));
        match owner {
            Drag::Program => w.mouse(pos, Action::Press, Some(Button::Left), e.modifiers),
            Drag::Selection => w.redraw(),
            Drag::Scrollbar => self.scrub(pos),
        }
    }

    pub fn motion(self, e: &MouseEvent) {
        let w = self.widget;
        let pos = e.position;
        match self.active.get().map(|a| a.0) {
            Some(Drag::Program) => w.mouse(pos, Action::Motion, Some(Button::Left), e.modifiers),
            Some(Drag::Scrollbar) => self.scrub(pos),
            Some(Drag::Selection) => {
                w.run(|s| {
                    let pixel = w.pixels(pos);
                    let cell = s.vt.grid_ref(GridPoint::Viewport(w.cell(pos)))?;
                    let geometry = gesture::Geometry {
                        cell_width: w.width.round() as u32,
                        columns: s.vt.cols()?.into(),
                        screen_height: s.vt.rows()? as u32 * LINE_HEIGHT as u32,
                        padding_left: 0,
                    };
                    let selection = gesture::DragEvent::new()?
                        .set_position(pixel.x.into(), pixel.y.into())?
                        .apply(&mut s.gesture, &s.vt, cell, geometry)?;
                    s.vt.set_selection(selection.as_ref())?;
                    Ok(())
                });
                w.redraw();
            }
            None if e.pressed_button.is_none()
                && !e.modifiers.shift
                && w.run(|s| s.vt.is_mouse_tracking()) == Some(true) =>
            {
                w.mouse(pos, Action::Motion, None, e.modifiers)
            }
            None => {}
        }
    }

    pub fn end(self, pos: Location, mods: Modifiers) {
        let w = self.widget;
        let Some((owner, _)) = self.active.replace(None) else {
            return;
        };
        match owner {
            Drag::Program => w.mouse(pos, Action::Release, Some(Button::Left), mods),
            Drag::Selection => {
                w.run(|s| gesture::ReleaseEvent::new()?.apply(&mut s.gesture, &s.vt, None));
            }
            Drag::Scrollbar => {}
        }
    }

    pub fn touch(self, e: &nsh_core::TouchEvent) {
        let Some(p) = e
            .points
            .iter()
            .find(|p| p.changed)
            .or_else(|| e.points.first())
        else {
            return;
        };
        #[cfg(target_os = "ios")]
        self.widget.track_touch(e, p);
        // AppKit can cancel the click during a drag. Its original touch path
        // still reports release/cancellation, including outside the widget.
        if matches!(e.phase, TouchPhase::End | TouchPhase::Cancel)
            && let Some((_, origin)) = self.active.get()
        {
            self.end(point(p.page.x - origin.x, p.page.y - origin.y), e.modifiers);
        }
    }

    pub fn menu(self, e: &ContextMenuEvent) {
        let w = self.widget;
        if !e.modifiers.shift && w.run(|s| s.vt.is_mouse_tracking()) == Some(true) {
            for a in [Action::Press, Action::Release] {
                w.mouse(e.position, a, Some(Button::Right), e.modifiers);
            }
        } else {
            let selected = w.run(|s| Ok(s.vt.selection()?.is_some())).unwrap_or(false);
            w.cx.emit(GhosttyTerminalEvent::ContextMenu(selected));
        }
    }
}
