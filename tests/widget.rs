//! Mount real NSH components. No PTY or host outside the test is needed.
use nsh_core::{prelude::*, time::Clock};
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
        .child(text(move || format!("grid{}", grid.get())))
        .child(text(move || format!("events{}", events.get())))
}

fn mount(tui: bool) -> Headless {
    let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<Fixture>(move || {
        FixtureProps { tui }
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
