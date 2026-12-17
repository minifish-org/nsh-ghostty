//! A tap, scroll and selection are mutually exclusive. Never press a
//! remote mouse button until UIKit has confirmed a tap.
use crate::Widget;
use ghostty_vt::{
    mouse::{Action, Button},
    selection::{SelectWordOptions, Selection},
    terminal::{Point as GridPoint, PointCoordinate},
};
use nsh_core::{
    EditAction, PayloadValue, TouchEvent, TouchPhase, TouchPoint,
    element::{EventKind, EventPayload, input, overlay},
    prelude::*,
};

type Pos = Point<Points>;
type Cell = (u32, u16);

fn grid((y, x): Cell) -> GridPoint {
    GridPoint::Viewport(PointCoordinate { x, y })
}

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Idle,
    Tap(f64),
    Scroll(f32),
    Sweep(Cell, Cell),
    Handle(Cell, Pos),
}

#[derive(Clone, Copy)]
pub struct Touch {
    pub finger: Stored<bool>,
    phase: Stored<Phase>,
    origin: Stored<Pos>,
    active: Signal<bool>,
    menu: Stored<Option<ElementRef>>,
    reader: ElementRef,
}

impl Touch {
    pub fn new() -> Self {
        Self {
            finger: stored(false),
            phase: stored(Phase::Idle),
            origin: stored(Pos::default()),
            active: signal(false),
            menu: stored(None),
            reader: element_ref(),
        }
    }

    fn close(self) {
        if let Some(host) = self.menu.replace(None) {
            host.close_edit_menu();
        }
    }
}

impl Widget {
    fn range(self) -> Option<(Cell, Cell)> {
        self.run(|s| {
            s.screen.read(&s.vt, |f| {
                let mut rows = f.lines.iter().enumerate().filter_map(|(y, line)| {
                    line.selection.map(|(a, b)| ((y as u32, a), (y as u32, b)))
                });
                let (first, last) = rows.next()?;
                Some((first, rows.next_back().map_or(last, |r| r.1)))
            })
        })
        .flatten()
    }

    fn at(self, pos: Pos) -> Cell {
        let p = self.cell(pos);
        (p.y, p.x)
    }

    fn center(self, (row, col): Cell) -> Pos {
        point(
            px((col as f32 + 0.5) * self.metrics.get().width),
            px((row as f32 + 0.5) * self.metrics.get().height),
        )
    }

    pub fn dismiss_selection(self) {
        self.touch.close();
        if self.touch.active.get_untracked() {
            self.touch.active.set(false);
            self.run(|s| {
                s.vt.set_selection(None)?;
                Ok(())
            });
            self.redraw();
        }
    }

    pub fn track_touch(self, e: &TouchEvent, p: &TouchPoint) {
        let t = self.touch;
        t.finger.replace(p.pointer_type == PointerType::Touch);
        if !t.finger.get() {
            return;
        }
        match e.phase {
            TouchPhase::Start if e.points.len() == 1 => {
                t.close();
                t.origin.replace(p.page - p.location);
                t.phase.replace(Phase::Tap(e.timestamp));
            }
            TouchPhase::Cancel | TouchPhase::Start => {
                t.phase.replace(Phase::Idle);
            }
            TouchPhase::End => {
                if let Phase::Tap(start) = t.phase.get()
                    && e.timestamp - start >= f64::from(nsh_core::input::LONG_PRESS)
                {
                    self.word(p.location);
                }
                if matches!(t.phase.get(), Phase::Sweep(..)) {
                    self.finish_drag();
                }
            }
            _ => {}
        }
    }

    fn tap(self, e: &PressEvent) {
        if !matches!(self.touch.phase.replace(Phase::Idle), Phase::Tap(_)) {
            return;
        }
        if self.touch.active.get_untracked() {
            self.dismiss_selection();
            return;
        }
        if self.read_only.get_untracked() {
            return;
        }
        self.sink.focus();
        if self.run(|s| s.vt.is_mouse_tracking()) == Some(true) {
            for action in [Action::Press, Action::Release] {
                self.mouse(e.position, action, Some(Button::Left), e.modifiers);
            }
        }
    }

    fn word(self, pos: Pos) {
        if !matches!(self.touch.phase.get(), Phase::Tap(_))
            || self.composition.get_untracked().is_some()
        {
            return;
        }
        let cell = self.at(pos);
        self.run(|s| {
            let at = s.vt.grid_ref(grid(cell))?;
            let selection =
                s.vt.select_word(SelectWordOptions::new(at.clone()))?
                    .unwrap_or_else(|| Selection::new(at.clone(), at, false));
            s.vt.set_selection(Some(&selection))?;
            Ok(())
        });
        self.redraw();
        if let Some((a, b)) = self.range() {
            self.touch.phase.replace(Phase::Sweep(a, b));
            self.touch.active.set(true);
        }
    }

    fn drag(self, e: &ResponderEvent) {
        let phase = self.touch.phase.get();
        let position = e.page - self.touch.origin.get();
        let (fixed, to) = match phase {
            Phase::Handle(anchor, delta) => (anchor, self.at(position + delta)),
            Phase::Sweep(a, b) => {
                let cell = self.at(position);
                if cell < a {
                    (b, cell)
                } else {
                    (a, cell.max(b))
                }
            }
            Phase::Scroll(y) => {
                let lines = ((y - e.page.y.0) / self.metrics.get().height).trunc() as i32;
                if lines != 0 {
                    self.touch
                        .phase
                        .replace(Phase::Scroll(y - lines as f32 * self.metrics.get().height));
                    self.wheel(lines, e.location, e.modifiers);
                }
                return;
            }
            _ => return,
        };
        self.run(|s| {
            let selection =
                Selection::new(s.vt.grid_ref(grid(fixed))?, s.vt.grid_ref(grid(to))?, false);
            s.vt.set_selection(Some(&selection))?;
            Ok(())
        });
        self.redraw();
    }

    fn finish_drag(self) {
        if matches!(
            self.touch.phase.replace(Phase::Idle),
            Phase::Sweep(..) | Phase::Handle(..)
        ) {
            request_animation_frame(move |_| self.show_menu(false));
        }
    }

    fn show_menu(self, all: bool) {
        if !self.touch.active.get_untracked() {
            return;
        }
        let Some((a, b)) = self.range() else {
            return;
        };
        let left = self.center(a);
        let right = self.center(b);
        let offset = self.touch.origin.get();
        let rect = bounds(
            offset
                + point(
                    left.x.min(right.x) - px(self.metrics.get().width / 2.),
                    left.y - px(self.metrics.get().height),
                ),
            size(
                (left.x - right.x).abs() + px(self.metrics.get().width),
                right.y - left.y + px(2. * self.metrics.get().height),
            ),
        );
        let host = if self.focused.get_untracked() {
            self.sink
        } else {
            self.touch.reader
        };
        let mut actions = vec![EditAction::Copy, EditAction::Paste];
        if !all {
            actions.push(EditAction::SelectAll);
        }
        self.touch.menu.replace(Some(host));
        host.open_edit_menu(rect, actions);
    }

    pub fn edit_action(self, p: &EventPayload) {
        if self.touch.menu.get().is_none() {
            return;
        }
        let EventPayload::Map(fields) = p else {
            return;
        };
        for (k, value) in fields {
            let PayloadValue::Str(action) = value else {
                continue;
            };
            if *k != "action" {
                continue;
            }
            if action.as_str() == EditAction::Copy.js_name() {
                if let Some(text) = self.run(|s| s.selection_text())
                    && !text.is_empty()
                {
                    drop(set_clipboard_text(text));
                }
                self.dismiss_selection();
            } else if action.as_str() == EditAction::SelectAll.js_name() {
                self.select_all();
                self.show_menu(true);
            }
        }
    }

    fn handle(self, first: bool) -> impl IntoElement {
        let place = computed(move || {
            self.revision.get();
            let (a, b) = self.range()?;
            let pos = self.touch.origin.get() + self.center(if first { a } else { b });
            Some(
                pos + point(
                    px(if first {
                        -self.metrics.get().width / 2.
                    } else {
                        self.metrics.get().width / 2.
                    }),
                    px(if first { -7. } else { 7. }),
                ),
            )
        });
        let tint = AdaptiveColor::rgb(0x007aff, 0x409cff);
        view()
            .absolute()
            .w(px(32.))
            .h(px(32.))
            .left(move || place.get().unwrap_or_default().x - px(16.))
            .top(move || place.get().unwrap_or_default().y - px(16.))
            .opacity(move || if place.get().is_some() { 1.0_f32 } else { 0. })
            .keep_touches(true)
            .claim_touches(TouchClaim::on_start().ask(move |r: &ClaimRequest| {
                if place.get_untracked().is_some() {
                    r.claim();
                }
            }))
            .child(
                view()
                    .absolute()
                    .bg(tint)
                    .w(px(2.))
                    .h(px(self.metrics.get().height))
                    .left(px(15.))
                    .top(px(if first { 14. } else { 0. }))
                    .pointer_events(PointerEvents::None),
            )
            .child(
                view()
                    .absolute()
                    .bg(tint)
                    .w(px(10.))
                    .h(px(10.))
                    .rounded_full()
                    .left(px(11.))
                    .top(px(if first { 4. } else { 18. }))
                    .pointer_events(PointerEvents::None),
            )
            .on_responder_grant(move |e: &ResponderEvent| {
                self.touch.close();
                if let Some((a, b)) = self.range() {
                    let (anchor, moving) = if first { (b, a) } else { (a, b) };
                    let offset = self.touch.origin.get() + self.center(moving) - e.page;
                    self.touch.phase.replace(Phase::Handle(anchor, offset));
                }
            })
            .on_responder_move(move |e: &ResponderEvent| self.drag(e))
            .on_responder_release(move |_: &ResponderEvent| self.finish_drag())
            .on_responder_terminate(move |_: &ResponderEvent| {
                self.touch.phase.replace(Phase::Idle);
            })
    }
}

pub fn decorate(w: Widget, pane: View) -> impl IntoElement {
    pane.on_press(move |e: &PressEvent| w.tap(e))
        .on_long_press(move |e: &PressEvent| w.word(e.position))
        .claim_touches(TouchClaim::on_move().ask(move |r: &ClaimRequest| {
            if w.touch.finger.get()
                && (matches!(w.touch.phase.get(), Phase::Sweep(..))
                    || r.event.gesture.delta.y.0.abs() > 4.)
            {
                r.claim();
            }
        }))
        .on_responder_grant(move |e: &ResponderEvent| {
            if !matches!(w.touch.phase.get(), Phase::Sweep(..)) {
                w.dismiss_selection();
                w.touch.phase.replace(Phase::Scroll(e.page.y.0));
            }
        })
        .on_responder_move(move |e: &ResponderEvent| w.drag(e))
        .on_responder_release(move |_: &ResponderEvent| w.finish_drag())
        .on_responder_terminate(move |_: &ResponderEvent| {
            w.touch.phase.replace(Phase::Idle);
        })
        .child(when(
            move || w.touch.active.get(),
            move || {
                // A read-only edit-menu host preserves the keyboard-hidden grid.
                overlay()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(
                        input()
                            .element_ref(&w.touch.reader)
                            .readonly(true)
                            .multiline(true)
                            .absolute()
                            .w(px(1.))
                            .h(px(1.))
                            .opacity(0.02)
                            .pointer_events(PointerEvents::None)
                            .paste_behavior(PasteBehavior::Report)
                            .on_paste(move |e: &PasteEvent| w.paste(e.text.clone()))
                            .on(EventKind::EditAction, move |p: &EventPayload| {
                                w.edit_action(p)
                            }),
                    )
                    .child(w.handle(true))
                    .child(w.handle(false))
            },
        ))
}
