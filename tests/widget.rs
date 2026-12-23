//! Mount real NSH components. No PTY or host outside the test is needed.
use nsh_core::{EventKind, EventPayload, keymap::Modifiers, prelude::*, time::Clock};
use nsh_engine::EngineConfig;
use nsh_ghostty::{
    GhosttyTerminal, GhosttyTerminalApi, GhosttyTerminalEvent, TUI_SCROLLBAR_COLS, cell_width,
    ghostty_terminal,
};
use nsh_testing::Headless;
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, PartialEq, Props)]
struct FixtureProps {
    tui: bool,
    read_only: bool,
    option: bool,
}

#[component]
fn Fixture(props: FixtureProps) -> impl IntoElement {
    let terminal = component_ref::<GhosttyTerminal>();
    let events = signal(String::new());
    let focus = signal(String::new());
    let grid = signal(String::new());
    let wide = signal(false);
    let height = signal(435.);
    nsh_core::element::on_host_event("height", move |data| {
        height.set(data.as_f64().unwrap() as f32);
    });
    // Independent of test clicks so output can arrive with the button held.
    nsh_core::element::on_host_event("output", move |data| {
        let api = terminal.api::<GhosttyTerminalApi>().unwrap();
        for chunk in data.as_str().unwrap().as_bytes().chunks(3) {
            api.write_bytes(chunk);
        }
    });
    let cw = if props.tui {
        measure_text("13px monospace", "0000000000").0 / 10.
    } else {
        cell_width(false)
    };
    let extra = if props.tui {
        f32::from(TUI_SCROLLBAR_COLS)
    } else {
        0.
    };
    view()
        .child(
            ghostty_terminal()
                .test_id("pane")
                .tui(props.tui)
                .read_only(props.read_only)
                .option_as_alt(props.option)
                .external_reports(true)
                .component_ref(&terminal)
                .w(move || px(cw * (extra + if wide.get() { 91.3 } else { 80.3 })))
                .h(move || px(height.get()))
                .clipboard_write(true)
                .on_focus_changed(move |has_focus: &bool| {
                    focus.update(|log| log.push(if *has_focus { '+' } else { '-' }));
                })
                .on_input(move |input: &Vec<u8>| {
                    events.update(|v| v.push_str(&format!(" I{input:?}")))
                })
                .on_reply(move |bytes: &Vec<u8>| {
                    events.update(|v| v.push_str(&format!(" R{bytes:?}")))
                })
                .on_clipboard_write(move |clip: &SharedString| {
                    events.update(|v| v.push_str(&format!(" C{clip}")))
                })
                .on_open_link(move |uri: &SharedString| events.set(format!(" {uri}")))
                .on_failure(move |message: &SharedString| panic!("component failure {message}"))
                .on_resize(move |e: &GhosttyTerminalEvent| {
                    if let GhosttyTerminalEvent::Resize(cols, rows) = e {
                        grid.update(|s| s.push_str(&format!(" {cols}x{rows}")));
                    }
                }),
        )
        .child(
            view()
                .test_id("send")
                .w(px(90.))
                .h(px(20.))
                .on_press(move || {
                    let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                    api.write_bytes(b"a\x1b[6n\x1b]52;c;5L");
                    api.write_bytes(b"it\x07\x1b[?1h");
                    api.send_key("ArrowUp", "ArrowUp", Default::default());
                    wide.set(true);
                }),
        )
        .child(
            view()
                .test_id("track")
                .w(px(90.))
                .h(px(20.))
                .on_press(move || {
                    let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                    api.write_bytes(b"\x1b[?1049h\x1b[?1002h\x1b[?1006h");
                }),
        )
        .child(
            view()
                .test_id("agent")
                .w(px(90.))
                .h(px(20.))
                .on_press(move || {
                    let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                    api.write_bytes(b"\x1b[?1004h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[>5u");
                    api.focus();
                }),
        )
        .child(
            view()
                .test_id("lines")
                .w(px(90.))
                .h(px(20.))
                .on_press(move || {
                    let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                    for n in 0..60 {
                        api.write_bytes(format!("line{n:02}\r\n").as_bytes());
                    }
                    api.write_bytes(b"https://example.org");
                }),
        )
        .child(
            view()
                .test_id("copy")
                .w(px(90.))
                .h(px(20.))
                .on_press(move || {
                    let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                    let text = api.selection_text();
                    events.set(format!(" {}", text.replace('\n', "|")));
                }),
        )
        .child(text(move || format!("grid{}", grid.get())))
        .child(text(move || format!("focus{}", focus.get())))
        .child(text(move || format!("events{}", events.get())))
}

fn mount(tui: bool) -> Headless {
    mount_with(tui, false, false)
}

fn mount_with(tui: bool, read_only: bool, option: bool) -> Headless {
    let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<Fixture>(move || {
        FixtureProps {
            tui,
            read_only,
            option,
        }
    }));
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.viewport = size(px(1200.), px(700.));
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:grid 80x24").unwrap();
    app
}

#[test]
fn tui_wheels_reach_the_program_only_when_it_requests_mouse_reports() {
    let mut app = mount(true);
    let step = point(px(0.), px(nsh_ghostty::LINE_HEIGHT));
    app.wheel("id:pane", step).unwrap();
    assert!(app.shows("events"));
    app.press("id:track").unwrap();
    app.wheel("id:pane", step).unwrap();
    let report = format!("events I{:?}", b"\x1b[<65;37;13M");
    assert!(app.shows(&report), "{:?}", app.screen().texts());
}

#[test]
fn composition_after_ascii_only_sends_confirmed_text() {
    let mut app = mount(false);
    let field = "label:Terminal input";
    app.type_text(field, "ab").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    // AppKit input methods can add a space if the field still ends in ASCII.
    #[cfg(target_os = "macos")]
    assert_eq!(app.screen().input_text(field).unwrap(), Some(""));
    app.compose(field, "nih").unwrap();
    app.compose(field, "ni").unwrap();
    assert!(app.shows("events I[97] I[98]"));
    app.type_text(field, "你").unwrap();
    assert!(app.shows("events I[97] I[98] I[228, 189, 160]"));
}

#[test]
fn both_paths_report_geometry_and_keep_program_replies_separate() {
    for tui in [false, true] {
        let mut app = mount(tui);
        app.press("id:send").unwrap();
        app.run_for(Duration::from_millis(180)).unwrap();
        assert!(
            app.shows("grid 80x24 91x24"),
            "tui={tui}: {:?}",
            app.screen().texts()
        );
        assert!(
            app.shows("events R[27, 91, 49, 59, 50, 82] C中 I[27, 79, 65]"),
            "tui={tui}: {:?}",
            app.screen().texts()
        );
    }
}

fn answer(app: &mut Headless) {
    let output = format!(
        "\x1b[?2026h\x1b[H\x1b[32m{}\x1b[0m中文 🐈\r\n    return 42;\x1b[?2026l",
        "x".repeat(79)
    );
    app.send_host_event("output", output.into()).unwrap();
}

fn pointer(app: &mut Headless, kind: EventKind, x: f32, y: f32, modifiers: Modifiers) {
    let pane = app.screen().id("label:Terminal").unwrap();
    let position = point(px(x), px(y));
    let payload = if kind == EventKind::PressDown {
        EventPayload::Press(PressEvent {
            position,
            page_position: position,
            modifiers,
            clicks: 1,
        })
    } else {
        let mut e = MouseEvent::default();
        e.position = position;
        e.page_position = position;
        e.modifiers = modifiers;
        EventPayload::Mouse(e)
    };
    app.engine().control().dispatch_event(pane, kind, payload);
    app.run_for(Duration::from_millis(10)).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn mac_agent_pointer_press_does_not_blur_and_refocus_the_input() {
    let mut app = mount(false);
    app.press("id:agent").unwrap();
    app.wait_for("text:focus+").unwrap();
    // Use the desktop press path. Directly dispatching PressDown skips
    // NSH's decision to end editing outside a focused input.
    app.drag("label:Terminal", point(px(40.), px(0.)), Default::default())
        .unwrap();
    app.run_for(Duration::from_millis(80)).unwrap();
    let down = b"\x1b[<0;41;13M";
    let up = b"\x1b[<0;46;13m";
    assert!(
        app.shows(&format!("events I{down:?} I{up:?}")),
        "{:?}",
        app.screen().texts()
    );
    assert!(app.shows("focus+"), "{:?}", app.screen().texts());
}

#[test]
fn a_tracking_program_receives_the_release_cell_without_extra_motion() {
    let mut app = mount(false);
    app.press("id:track").unwrap();
    let plain = Modifiers::default();
    // The program owns both the release position and its selection bounds.
    // Do not synthesize a drag when mouse-up lands in a different cell.
    pointer(&mut app, EventKind::PressDown, 1., 8., plain);
    pointer(&mut app, EventKind::MouseMove, 17., 8., plain);
    pointer(&mut app, EventKind::MouseUp, 33., 8., plain);
    pointer(&mut app, EventKind::MouseUp, 33., 8., plain);
    let expected = format!(
        "events I{:?} I{:?} I{:?}",
        b"\x1b[<0;1;1M", b"\x1b[<32;3;1M", b"\x1b[<0;5;1m",
    );
    assert!(app.shows(&expected), "{:?}", app.screen().texts());

    // A normal click in the same cell must not become a drag.
    pointer(&mut app, EventKind::PressDown, 1., 8., plain);
    pointer(&mut app, EventKind::MouseUp, 2., 8., plain);
    let expected = format!("{expected} I{:?} I{:?}", b"\x1b[<0;1;1M", b"\x1b[<0;1;1m");
    assert!(app.shows(&expected), "{:?}", app.screen().texts());
}

#[test]
fn mouse_tracking_delivers_one_press_drag_release_and_no_local_selection() {
    let mut app = mount(false);
    app.press("id:track").unwrap();
    answer(&mut app);
    let plain = Modifiers::default();
    // Pi copies on release. Losing or repeating that last report changes
    // the contents of the clipboard even if the highlight looks right.
    pointer(&mut app, EventKind::PressDown, 1., 8., plain);
    pointer(&mut app, EventKind::MouseMove, 1., 45., plain);
    pointer(&mut app, EventKind::MouseUp, 1., 45., plain);
    pointer(&mut app, EventKind::MouseUp, 1., 45., plain);
    let expected = format!(
        "events I{:?} I{:?} I{:?}",
        b"\x1b[<0;1;1M", b"\x1b[<32;1;3M", b"\x1b[<0;1;3m",
    );
    assert!(app.shows(&expected), "{:?}", app.screen().texts());
    app.press("id:copy").unwrap();
    assert!(app.shows("events"), "{:?}", app.screen().texts());
}

#[test]
fn agent_paste_is_one_input_and_clears_the_previous_local_selection() {
    let mut app = mount(false);
    answer(&mut app);
    app.press("id:agent").unwrap();
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    pointer(&mut app, EventKind::PressDown, 1., 45., shift);
    pointer(&mut app, EventKind::MouseMove, 160., 45., shift);
    pointer(&mut app, EventKind::MouseUp, 160., 45., shift);
    assert!(app.shows("events"), "{:?}", app.screen().texts());
    app.press("id:copy").unwrap();
    assert!(
        app.shows("events     return 42;"),
        "{:?}",
        app.screen().texts()
    );
    let mut paste = nsh_core::PasteEvent::default();
    paste.text = "中文 🐈\n    return 42;".into();
    app.paste("label:Terminal input", &paste).unwrap();
    let bytes = format!("\x1b[200~{}\x1b[201~", paste.text);
    assert!(
        app.shows(&format!("events     return 42; I{:?}", bytes.as_bytes())),
        "{:?}",
        app.screen().texts()
    );
    app.press("id:copy").unwrap();
    assert!(app.shows("events"), "{:?}", app.screen().texts());
}

#[test]
fn local_drags_include_the_release_cell_even_if_the_last_move_was_short() {
    for shift in [false, true] {
        for reverse in [false, true] {
            let mut app = mount(false);
            if shift {
                app.press("id:track").unwrap();
            }
            app.send_host_event("output", "SAMPLE END".into()).unwrap();
            let mods = Modifiers {
                shift,
                ..Default::default()
            };
            let (start, last_move, up) = if reverse {
                (80., 18., 1.)
            } else {
                (1., 60., 80.)
            };
            pointer(&mut app, EventKind::PressDown, start, 8., mods);
            pointer(&mut app, EventKind::MouseMove, last_move, 8., mods);
            pointer(&mut app, EventKind::MouseUp, up, 8., mods);
            app.press("id:copy").unwrap();
            assert!(
                app.shows("events SAMPLE END"),
                "shift={shift} reverse={reverse}: {:?}",
                app.screen().texts()
            );
        }
    }
}

#[test]
fn a_click_after_a_drag_does_not_extend_the_old_selection() {
    let mut app = mount(false);
    app.send_host_event("output", "SAMPLE END".into()).unwrap();
    let plain = Modifiers::default();
    pointer(&mut app, EventKind::PressDown, 1., 8., plain);
    pointer(&mut app, EventKind::MouseMove, 80., 8., plain);
    pointer(&mut app, EventKind::MouseUp, 80., 8., plain);
    pointer(&mut app, EventKind::PressDown, 34., 8., plain);
    pointer(&mut app, EventKind::MouseUp, 35., 8., plain);
    app.press("id:copy").unwrap();
    assert!(app.shows("events"), "{:?}", app.screen().texts());
}

#[test]
fn selecting_a_streamed_answer_preserves_unicode_wraps_and_indentation() {
    for reverse in [false, true] {
        let mut app = mount(false);
        answer(&mut app);
        let (mut a, mut b) = ((1., 8.), (160., 45.));
        if reverse {
            std::mem::swap(&mut a, &mut b);
        }
        let plain = Modifiers::default();
        pointer(&mut app, EventKind::PressDown, a.0, a.1, plain);
        pointer(&mut app, EventKind::MouseMove, b.0, b.1, plain);
        pointer(&mut app, EventKind::MouseUp, b.0, b.1, plain);
        app.press("id:copy").unwrap();
        let expected = format!("events {}中文 🐈|    return 42;", "x".repeat(79));
        assert!(
            app.shows(&expected),
            "reverse={reverse}: {:?}",
            app.screen().texts()
        );
    }
}

#[test]
fn the_program_can_refresh_its_status_during_a_shift_drag() {
    let mut app = mount(false);
    app.press("id:agent").unwrap();
    answer(&mut app);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    pointer(&mut app, EventKind::PressDown, 1., 45., shift);
    pointer(&mut app, EventKind::MouseMove, 80., 45., shift);
    // A synchronized status-line update starts during the drag. The DSR
    // reply proves the cursor moved while the button was still down.
    app.send_host_event("output", "\x1b[?2026h\x1b[24;1Hbusy\x1b[6n".into())
        .unwrap();
    let reply = format!("events R{:?}", b"\x1b[24;5R");
    app.wait_for(&format!("text:{reply}")).unwrap();
    pointer(&mut app, EventKind::MouseMove, 160., 45., shift);
    app.send_host_event("output", "\x1b[?2026l".into()).unwrap();
    pointer(&mut app, EventKind::MouseUp, 160., 45., shift);
    assert!(app.shows(&reply));
    app.press("id:copy").unwrap();
    assert!(
        app.shows("events     return 42;"),
        "{:?}",
        app.screen().texts()
    );
}

#[test]
fn shift_extends_selection_and_command_click_follows_web_link() {
    let mut app = mount(false);
    app.press("id:lines").unwrap();
    let plain = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..plain
    };
    let cmd = Modifiers { cmd: true, ..plain };
    for (x, y, mods) in [(1., 8., plain), (50., 27., shift)] {
        pointer(&mut app, EventKind::PressDown, x, y, mods);
        pointer(&mut app, EventKind::MouseUp, x, y, mods);
    }
    app.press("id:copy").unwrap();
    assert!(
        app.shows("events line37|line38"),
        "{:?}",
        app.screen().texts()
    );
    pointer(&mut app, EventKind::PressDown, 14., 422., cmd);
    pointer(&mut app, EventKind::MouseUp, 14., 422., cmd);
    assert!(
        app.shows("events https://example.org"),
        "{:?}",
        app.screen().texts()
    );
}

#[test]
fn program_press_clears_local_text_and_the_shift_anchor() {
    let mut app = mount(false);
    app.press("id:track").unwrap();
    app.press("id:lines").unwrap();
    let plain = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..plain
    };
    let drag = |app: &mut Headless, y, mods| {
        pointer(app, EventKind::PressDown, 1., y, mods);
        pointer(app, EventKind::MouseMove, 60., y, mods);
        pointer(app, EventKind::MouseUp, 60., y, mods);
    };
    drag(&mut app, 8., shift);
    app.press("id:copy").unwrap();
    assert!(app.shows("events line37"), "{:?}", app.screen().texts());

    drag(&mut app, 27., plain);
    let press = format!("events line37 I{:?}", b"\x1b[<0;1;2M");
    assert!(
        app.screen().texts().iter().any(|s| s.starts_with(&press)),
        "{:?}",
        app.screen().texts()
    );
    app.press("id:copy").unwrap();
    assert!(app.shows("events"), "{:?}", app.screen().texts());

    drag(&mut app, 45., shift);
    app.press("id:copy").unwrap();
    assert!(app.shows("events line39"), "{:?}", app.screen().texts());
}

#[test]
fn holding_a_drag_above_the_grid_scrolls_until_release() {
    let mut app = mount(false);
    app.press("id:lines").unwrap();
    let plain = Modifiers::default();
    pointer(&mut app, EventKind::PressDown, 48., 28., plain);
    pointer(&mut app, EventKind::MouseMove, 1., -27., plain);
    for _ in 0..5 {
        app.run_for(Duration::from_millis(50)).unwrap();
    }
    pointer(&mut app, EventKind::MouseUp, 1., -27., plain);
    app.press("id:copy").unwrap();
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|s| s.contains("line34|line35|line36|line37")),
        "{:?}",
        app.screen().texts()
    );
    let previous = format!("{:?}", app.screen().texts());
    app.run_for(Duration::from_millis(100)).unwrap();
    app.press("id:copy").unwrap();
    assert_eq!(previous, format!("{:?}", app.screen().texts()));
}

#[test]
fn read_only_sessions_allow_selection_without_emitting_input_replies_or_clipboard() {
    for tui in [false, true] {
        let mut app = mount_with(tui, true, false);
        app.press("id:send").unwrap();
        app.press("id:track").unwrap();
        app.wheel("id:pane", point(px(0.), px(30.))).unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        assert!(app.shows("events"), "{:?}", app.screen().texts());
        if !tui {
            assert!(app.screen().id("label:Terminal input").is_err());
            app.press("id:lines").unwrap();
            pointer(&mut app, EventKind::PressDown, 1., 8., Modifiers::default());
            pointer(
                &mut app,
                EventKind::MouseMove,
                60.,
                8.,
                Modifiers::default(),
            );
            pointer(&mut app, EventKind::MouseUp, 60., 8., Modifiers::default());
            app.press("id:copy").unwrap();
            assert!(app.shows("events line37"), "{:?}", app.screen().texts());
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn option_as_alt_applies_to_characters_and_arrows_only_when_enabled() {
    for enabled in [false, true] {
        let mut app = mount_with(false, false, enabled);
        pointer(
            &mut app,
            EventKind::PressDown,
            20.,
            15.,
            Modifiers::default(),
        );
        pointer(&mut app, EventKind::MouseUp, 20., 15., Modifiers::default());
        if enabled {
            app.press_key("alt+b").unwrap();
        }
        app.press_key("alt+left").unwrap();
        let expected = if enabled {
            "events I[27, 98] I[27, 98]"
        } else {
            "events I[27, 91, 49, 59, 51, 68]"
        };
        assert!(app.shows(expected), "{:?}", app.screen().texts());
    }
}

fn frames(app: &Headless) -> Vec<nsh_core::NodeId> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.kind == nsh_core::ViewKind::Image)
        .map(|node| node.id)
        .collect()
}

fn resize_over_picture(during_redraw: bool) -> Headless {
    let mut app = mount(false);
    let picture = concat!(
        "\x1b[?1049h\x1b[?25l\x1b[H",
        "\x1b_Ga=T,z=-1,i=42,f=24,s=1,v=1,c=80,r=23,C=1;/wAA\x1b\\",
        "\x1b[24;80H"
    );
    app.send_host_event("output", picture.into()).unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    let initial = frames(&app);
    assert_eq!(initial.len(), 1);
    loaded(&mut app, initial[0]);
    if during_redraw {
        app.send_host_event("output", "\x1b[?2026h\x1b[2J".into())
            .unwrap();
    }
    app.send_host_event("height", 363.into()).unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("grid 80x24 80x20"));
    assert_eq!(frames(&app), initial);
    app
}

#[test]
fn canvas_bridges_a_resize_but_expires_an_evicted_picture() {
    let mut app = resize_over_picture(false);
    app.run_for(Duration::from_millis(250)).unwrap();
    assert!(frames(&app).is_empty());
}

#[test]
fn canvas_accepts_a_synchronized_clear_immediately_after_resize() {
    let mut app = resize_over_picture(false);
    app.send_host_event("output", "\x1b[?2026h\x1b[2J".into())
        .unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert_eq!(frames(&app).len(), 1);
    app.send_host_event("output", "\x1b[?2026l".into()).unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(frames(&app).is_empty());
}

#[test]
fn canvas_resize_in_the_middle_of_a_redraw_does_not_expose_the_erase() {
    let mut app = resize_over_picture(true);
    let first = frames(&app)[0];
    let rest = concat!(
        "\x1b[H\x1b_Ga=T,z=-1,i=42,f=24,s=1,v=1,c=80,r=19,C=1;AP8A\x1b\\",
        "\x1b[?2026l"
    );
    app.send_host_event("output", rest.into()).unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    let [front, back] = frames(&app)[..] else {
        panic!("expected the old picture and its replacement")
    };
    assert_eq!(front, first);
    loaded(&mut app, back);
    assert_eq!(frames(&app), [back]);
}

fn loaded(app: &mut Headless, id: nsh_core::NodeId) {
    app.engine().control().dispatch_event(
        id,
        EventKind::Load,
        EventPayload::Image(size(DevicePixels(1), DevicePixels(1))),
    );
    app.run_for(Duration::from_millis(20)).unwrap();
}

#[test]
fn canvas_keeps_the_loaded_image_until_the_replacement_is_ready() {
    let mut app = mount(false);
    let send = |app: &mut Headless, data: &str| {
        let command = format!(
            "\x1b[?2026h\x1b[H\x1b_Ga=T,z=-1,i=42,f=24,s=1,v=1,c=3,r=2,C=1;{data}\x1b\\\x1b[?2026l"
        );
        app.send_host_event("output", command.into()).unwrap();
        app.run_for(Duration::from_millis(20)).unwrap();
    };
    send(&mut app, "/wAA");
    let [red] = frames(&app)[..] else {
        panic!("missing first frame")
    };
    loaded(&mut app, red);
    send(&mut app, "AP8A");
    let [front, green] = frames(&app)[..] else {
        panic!("expected a pending replacement")
    };
    assert_eq!(front, red);
    // A slow loader must not build an unbounded queue.
    send(&mut app, "AAD/");
    let [front, blue] = frames(&app)[..] else {
        panic!("expected two frames")
    };
    assert_eq!(front, red);
    assert_ne!(green, blue);
    loaded(&mut app, blue);
    assert_eq!(frames(&app), [blue]);
    app.send_host_event("output", "\x1b_Ga=d,d=A\x1b\\".into())
        .unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(frames(&app).is_empty());
}
