use crate::{GhosttyTerminalEvent, Session, Widget, input::modifiers};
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
            x: ((pos.x.0 / self.metrics.get().width) as u16).min(cols - 1),
            y: ((pos.y.0 / self.metrics.get().height) as u32).min(u32::from(rows - 1)),
        }
    }

    fn pixels(self, pos: Location) -> mouse::Position {
        // The layout has fractional points, but the encoder uses integer pixels.
        let (cols, rows) = self.grid.get().unwrap_or((1, 1));
        let [w, h] = self.pixel_cell.get().map(|p| p as f32);
        let cell = self.metrics.get();
        mouse::Position {
            x: (pos.x.0 / cell.width * w).clamp(0., cols as f32 * w - 1.),
            y: (pos.y.0 / cell.height * h).clamp(0., rows as f32 * h - 1.),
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
            if !self.read_only.get_untracked() && s.vt.is_mouse_tracking()? && !mods.shift {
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
                    .encode(key, key, Modifiers::default(), key::Action::Press, false)?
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
    Link(PointCoordinate),
    Selection,
    Extend,
    Scrollbar,
}

#[derive(Clone, Copy)]
pub struct Pointer {
    widget: Widget,
    active: Stored<Option<(Drag, Location)>>,
    start: nsh_core::time::Instant,
    fraction: Stored<f32>,
    drag_pos: Stored<Location>,
    scroll_timer: Stored<Option<Spawned<()>>>,
    link: Stored<Option<String>>,
}

impl Pointer {
    pub fn new(widget: Widget) -> Self {
        Self {
            widget,
            active: stored(None),
            start: now(),
            fraction: stored(0.),
            drag_pos: stored(point(px(0.), px(0.))),
            scroll_timer: stored(None),
            link: stored(None),
        }
    }

    pub fn wheel(self, e: &WheelEvent) {
        let h = self.widget.metrics.get().height;
        let delta = e.delta.points(px(h)).y.0 / h;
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
            let y = pos.y.0 / w.metrics.get().height / sb.len.max(1) as f32;
            w.scroll(ScrollViewport::Row(
                (y.clamp(0., 1.) * sb.total.saturating_sub(sb.len) as f32) as usize,
            ));
        }
    }

    fn stop_scroll(self) {
        if let Some(timer) = self.scroll_timer.replace(None) {
            timer.cancel();
        }
    }

    fn select(self, pos: Location, tick: bool) {
        let w = self.widget;
        self.drag_pos.replace(pos);
        let scroll = w.run(|s| {
            let [width, height] = w.pixel_cell.get();
            let geometry = gesture::Geometry {
                cell_width: width,
                columns: s.vt.cols()?.into(),
                screen_height: s.vt.rows()? as u32 * height,
                padding_left: 0,
            };
            let x = f64::from(w.pixels(pos).x);
            // Mouse reports stay inside the grid. Gesture coordinates must
            // preserve off-screen positions so Ghostty requests autoscroll.
            let y = f64::from(pos.y.0 / w.metrics.get().height * height as f32);
            let at = w.cell(pos);
            let selection = if tick {
                gesture::AutoscrollTickEvent::new()?
                    .set_position(x, y)?
                    .apply(&mut s.gesture, &s.vt, at, geometry)?
            } else {
                let cell = s.vt.grid_ref(GridPoint::Viewport(at))?;
                gesture::DragEvent::new()?.set_position(x, y)?.apply(
                    &mut s.gesture,
                    &s.vt,
                    cell,
                    geometry,
                )?
            };
            if !tick || selection.is_some() {
                s.vt.set_selection(selection.as_ref())?;
            }
            Ok(s.gesture.autoscroll(&s.vt)? != gesture::Autoscroll::None)
        });
        w.redraw();
        if scroll != Some(true) {
            self.stop_scroll();
        } else if self.scroll_timer.with(|t| t.is_none()) {
            self.scroll_timer
                .replace(Some(set_interval(Duration::from_millis(40), move || {
                    self.select(self.drag_pos.get(), true);
                })));
        }
    }

    pub fn down(self, e: &PressEvent) {
        let w = self.widget;
        #[cfg(target_os = "ios")]
        if w.touch.finger.get() {
            return;
        }
        if !w.read_only.get_untracked() {
            w.sink.focus();
        }
        self.stop_scroll();
        self.link.replace(None);
        let pos = e.position;
        let Some(owner) = w.run(|s| {
            let bar = s.vt.scrollbar()?;
            if bar.offset + bar.len < bar.total
                && pos.x.0 >= s.vt.cols()? as f32 * w.metrics.get().width - 6.
            {
                return Ok(Drag::Scrollbar);
            }
            if e.modifiers.cmd
                && let Some(link) = s.link_at(w.cell(pos))
            {
                self.link.replace(Some(link));
                return Ok(Drag::Link(w.cell(pos)));
            }
            if e.modifiers.shift && s.gesture.anchor(&s.vt)?.is_some() {
                return Ok(Drag::Extend);
            }
            if !w.read_only.get_untracked() && !e.modifiers.shift && s.vt.is_mouse_tracking()? {
                // The program owns this press. Neither Copy nor the next
                // Shift-drag should reuse the previous local selection.
                s.gesture.reset(&s.vt);
                s.vt.set_selection(None)?;
                return Ok(Drag::Program);
            }
            let cell = s.vt.grid_ref(GridPoint::Viewport(w.cell(pos)))?;
            let pixel = w.pixels(pos);
            let selection = gesture::PressEvent::new()?
                .set_position(pixel.x.into(), pixel.y.into())?
                .set_time(now().saturating_duration_since(self.start))?
                .set_repeat_interval(Duration::from_millis(500))?
                .set_repeat_distance(w.pixel_cell.get()[0].into())?
                .apply(&mut s.gesture, &s.vt, cell)?;
            s.vt.set_selection(selection.as_ref())?;
            Ok(Drag::Selection)
        }) else {
            return;
        };
        let origin = point(e.page_position.x - pos.x, e.page_position.y - pos.y);
        self.active.replace(Some((owner, origin)));
        self.drag_pos.replace(pos);
        match owner {
            Drag::Program => {
                w.redraw();
                w.mouse(pos, Action::Press, Some(Button::Left), e.modifiers);
            }
            Drag::Selection => w.redraw(),
            Drag::Extend => self.select(pos, false),
            Drag::Link(_) => {}
            Drag::Scrollbar => self.scrub(pos),
        }
    }

    pub fn motion(self, e: &MouseEvent) {
        let w = self.widget;
        let pos = e.position;
        match self.active.get().map(|a| a.0) {
            Some(Drag::Program) => {
                self.drag_pos.replace(pos);
                w.mouse(pos, Action::Motion, Some(Button::Left), e.modifiers);
            }
            Some(Drag::Scrollbar) => self.scrub(pos),
            Some(Drag::Selection | Drag::Extend) => self.select(pos, false),
            Some(Drag::Link(at)) => {
                if at != w.cell(pos) {
                    self.link.replace(None);
                }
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
        // Mouse-up can land in a new cell. Both Ghostty and tracking
        // programs can extend on motion and only finalize on release.
        let moved = || w.cell(pos) != w.cell(self.drag_pos.get());
        match owner {
            Drag::Program => {
                if moved() {
                    w.mouse(pos, Action::Motion, Some(Button::Left), mods);
                }
                w.mouse(pos, Action::Release, Some(Button::Left), mods);
            }
            Drag::Link(at) => {
                if let Some(link) = self.link.replace(None)
                    && at == w.cell(pos)
                    && w.session.with(|s| s.link_at(at)).as_deref() == Some(link.as_str())
                {
                    w.cx.emit(GhosttyTerminalEvent::OpenLink(link.into()));
                }
            }
            Drag::Selection | Drag::Extend => {
                if moved() {
                    self.select(pos, false);
                }
                self.stop_scroll();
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
        // The original touch path follows the drag even where AppKit stops
        // sending mouse moves to the pane, including beyond its top/bottom.
        let Some((owner, origin)) = self.active.get() else {
            return;
        };
        let pos = point(p.page.x - origin.x, p.page.y - origin.y);
        match e.phase {
            TouchPhase::Move
                if matches!(owner, Drag::Selection | Drag::Extend)
                    && (pos.y.0 < 0.
                        || pos.y.0
                            >= self.widget.grid.get().unwrap_or((1, 1)).1 as f32
                                * self.widget.metrics.get().height)
                    && self.drag_pos.get() != pos =>
            {
                self.select(pos, false)
            }
            TouchPhase::End | TouchPhase::Cancel => {
                if matches!(e.phase, TouchPhase::Cancel) {
                    self.link.replace(None);
                }
                self.end(pos, e.modifiers);
            }
            _ => {}
        }
    }

    pub fn menu(self, e: &ContextMenuEvent) {
        let w = self.widget;
        if !w.read_only.get_untracked()
            && !e.modifiers.shift
            && w.run(|s| s.vt.is_mouse_tracking()) == Some(true)
        {
            for a in [Action::Press, Action::Release] {
                w.mouse(e.position, a, Some(Button::Right), e.modifiers);
            }
        } else {
            let selected = w.run(|s| Ok(s.vt.selection()?.is_some())).unwrap_or(false);
            w.cx.emit(GhosttyTerminalEvent::ContextMenu(selected));
        }
    }
}
