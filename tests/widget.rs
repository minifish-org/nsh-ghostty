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
    let grid = signal(String::new());
    let wide = signal(false);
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
                .h(px(435.))
                .clipboard_write(true)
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
