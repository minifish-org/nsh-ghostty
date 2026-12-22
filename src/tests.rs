use super::session::{Effect, Session};
use ghostty_vt::{style::StyleColor, terminal::Mode};

fn session() -> Session {
    let mut t = Session::new(false, true, true).unwrap();
    t.resize(38, 6, 8, 18).unwrap();
    t
}

fn top(t: &Session) -> (String, u16, bool) {
    t.screen
        .read(&t.vt, |f| {
            (
                f.lines[0].runs.iter().map(|r| r.text.as_str()).collect(),
                f.cursor.viewport.unwrap().x,
                f.cursor.visible,
            )
        })
        .unwrap()
}

#[test]
fn synchronized_batches_obey_boundaries_across_every_split() {
    let status = "\x1b[?2026h\x1b[?25l\x1b[H\x1b[2K完成 🐈\x1b[4;2H\x1b[?25h\x1b[?2026l";
    let motion = "\x1b[?2026h\x1b[4;8H\x1b[?2026l";
    let data = format!("{status}{motion}");
    for split in 0..=data.len() {
        for sample in [false, true] {
            let mut t = session();
            t.feed(b"start\x1b[4;2H");
            assert_eq!(top(&t), ("start".into(), 1, true));
            t.feed(&data.as_bytes()[..split]);
            if sample {
                let before = if split < status.len() {
                    "start"
                } else {
                    "完成 🐈"
                };
                let col = if split == data.len() { 7 } else { 1 };
                assert_eq!(top(&t), (before.into(), col, true), "split {split}");
            }
            t.feed(&data.as_bytes()[split..]);
            assert_eq!(top(&t), ("完成 🐈".into(), 7, true), "split {split}");
        }
    }
}

#[test]
fn clean_rows_do_not_freeze_cursor() {
    let mut t = session();
    t.feed(b"x");
    assert_eq!(top(&t), ("x".into(), 1, true));
    t.feed(b"\x1b[8G\x1b[?25l");
    assert_eq!(top(&t), ("x".into(), 7, false));
    t.feed(b"\x1b[?2026hY");
    assert_eq!(top(&t), ("x".into(), 7, false));
    t.vt.set_mode(Mode::SYNC_OUTPUT, false).unwrap();
    assert_eq!(top(&t).1, 8);
}

#[test]
fn native_font_stack_keeps_ansi_faces_and_tui_geometry() {
    use super::{CellMetrics, canvas_font};
    use nsh_core::canvas::CanvasFont;

    let family = "JetBrains Mono NL, monospace, PingFang SC";
    for (prefix, weight, italic) in [
        ("", 400, false),
        ("bold ", 700, false),
        ("italic ", 400, true),
        ("italic bold ", 700, true),
    ] {
        let face = CanvasFont::parse(&canvas_font(prefix, 16., family)).unwrap();
        assert_eq!(face.family.as_deref(), Some(family));
        assert_eq!(face.size.0, 16.);
        assert_eq!(face.weight, weight);
        assert_eq!(face.italic, italic);
    }
    assert_eq!(
        CellMetrics::measure_with_family(true, 32., family),
        CellMetrics::measure(true, 13.)
    );
}

#[test]
fn mixed_graphemes_do_not_shift_following_cells() {
    let mut t = session();
    t.feed("a=>中🐈─┼e\u{301}Z".as_bytes());
    t.screen
        .read(&t.vt, |frame| {
            let spans: Vec<_> = frame.lines[0]
                .runs
                .iter()
                .map(|r| (r.col, r.width, r.text.as_str()))
                .collect();
            assert_eq!(
                spans,
                [
                    (0, 3, "a=>"),
                    (3, 2, "中"),
                    (5, 2, "🐈"),
                    (7, 1, "─"),
                    (8, 1, "┼"),
                    (9, 1, "e\u{301}"),
                    (10, 1, "Z"),
                ]
            );
            assert_eq!(frame.cursor.viewport.unwrap().x, 11);
        })
        .unwrap();
}

#[test]
fn text_style_cell_positions_and_alt_screen() {
    let mut t = session();
    t.feed("a界\x1b[38;2;17;34;51mZ".as_bytes());
    t.screen
        .read(&t.vt, |frame| {
            let spans = &frame.lines[0].runs;
            assert_eq!(spans[1].width, 2);
            assert_eq!(spans[2].col, 3);
            assert_eq!(
                spans[2].style.fg_color,
                StyleColor::Rgb(super::session::rgb8(0x112233))
            );
        })
        .unwrap();
    t.feed(b"\x1b[?1049h\x1b[Halt");
    assert_eq!(top(&t).0, "alt");
    t.feed(b"\x1b[?1049l");
    assert_eq!(top(&t).0, "a界Z");
}

#[test]
fn separate_replies_and_clipboard_in_stream_order() {
    for tui in [false, true] {
        let mut t = Session::new(tui, true, true).unwrap();
        assert!(t.feed(b"ab\x1b]52;c;5L").is_empty());
        let events = t.feed(b"it\x07\x1b[6n");
        assert!(
            matches!(&events[..], [Effect::Clipboard(s),Effect::Reply(b)] if s=="中" && b==b"\x1b[1;3R")
        );
        let mut denied = Session::new(tui, false, true).unwrap();
        assert!(denied.feed(b"\x1b]52;c;5Lit\x07\x1b]52;c;?\x07").is_empty());
    }
}

#[test]
fn a_fragmented_agent_clipboard_write_is_delivered_once_during_a_redraw() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let text = "fn 示例() {\n    🐈\n}";
    let data = STANDARD.encode(text);
    // Cover BEL and ST terminators, with a redraw on either side.
    for end in ["\x07", "\x1b\\"] {
        let stream = format!("\x1b[?2026h\x1b]52;c;{data}{end}\x1b[?2026l");
        for split in 0..=stream.len() {
            let mut t = session();
            let mut effects = t.feed(&stream.as_bytes()[..split]);
            effects.extend(t.feed(&stream.as_bytes()[split..]));
            assert!(
                matches!(
                    &effects[..],
                    [Effect::Hold(true), Effect::Clipboard(s), Effect::Hold(false)] if s == text
                ),
                "split {split}, end {end:?}"
            );
        }
    }
}

#[test]
fn selection_and_paste_use_ghostty_modes() {
    let mut t = session();
    t.feed("中文\r\ntwo\x1b[?2004h".as_bytes());
    let sel = t.vt.select_all().unwrap();
    t.vt.set_selection(sel.as_ref()).unwrap();
    assert_eq!(t.selection_text().unwrap().trim_end(), "中文\ntwo");
    assert_eq!(
        t.paste("中文".into()).unwrap(),
        "\x1b[200~中文\x1b[201~".as_bytes()
    );
    assert_eq!(t.search("two").unwrap(), 1);
    assert_eq!(t.highlights().unwrap().len(), 1);
}

#[test]
fn named_keys_control_chords_and_application_mode() {
    use ghostty_vt::key::Action::Press;
    use nsh_core::keymap::Modifiers;
    let mut t = session();
    let plain = Modifiers::default();
    assert_eq!(
        t.encode("Backspace", "Backspace", plain, Press, false)
            .unwrap(),
        b"\x7f"
    );
    assert_eq!(
        t.encode("Enter", "Enter", plain, Press, false).unwrap(),
        b"\r"
    );
    assert_eq!(t.encode(" ", "Space", plain, Press, false).unwrap(), b" ");
    let ctrl = Modifiers {
        ctrl: true,
        ..plain
    };
    assert_eq!(t.encode("c", "KeyC", ctrl, Press, false).unwrap(), b"\x03");
    assert_eq!(
        t.encode("ArrowUp", "ArrowUp", plain, Press, false).unwrap(),
        b"\x1b[A"
    );
    t.feed(b"\x1b[?1h");
    assert_eq!(
        t.encode("ArrowUp", "ArrowUp", plain, Press, false).unwrap(),
        b"\x1bOA"
    );
}

#[test]
fn command_c_only_reaches_programs_with_extended_keys() {
    use ghostty_vt::key::Action::Press;
    use nsh_core::keymap::Modifiers;
    let mut t = session();
    let cmd = Modifiers {
        cmd: true,
        ..Default::default()
    };
    let copy = |t: &mut Session| t.encode("c", "KeyC", cmd, Press, false).unwrap();
    assert!(copy(&mut t).is_empty());
    t.feed(b"\x1b[>5u");
    assert_eq!(copy(&mut t), b"\x1b[99;9u");
    t.feed(b"\x1b[<u");
    assert!(copy(&mut t).is_empty());
}

#[test]
fn composition_is_committed_once() {
    let mut input = super::input::TextEdit::default();
    assert_eq!(input.change("a", false), b"a");
    assert!(input.change("ani", true).is_empty());
    assert!(input.change("a你", true).is_empty());
    assert_eq!(input.commit(), "你".as_bytes());
    assert!(input.change("a你", false).is_empty());
    assert!(input.change("a你z", true).is_empty());
    assert!(input.change("a你", true).is_empty());
    assert!(input.commit().is_empty());
    assert_eq!(input.change("a你👩‍💻", false), "👩‍💻".as_bytes());
}

#[test]
fn mouse_bytes_remain_binary_and_follow_negotiated_format() {
    use ghostty_vt::mouse::{Action, Button, Position};
    let mut t = session();
    t.resize(160, 20, 8, 18).unwrap();
    let pos = Position { x: 960., y: 18. };
    let button = Some(Button::Left);
    t.feed(b"\x1b[?1002h");
    let report = t
        .report(pos, Action::Press, button, Default::default())
        .unwrap();
    assert!(std::str::from_utf8(&report).is_err());
    assert_eq!(report, b"\x1b[M \x99\x22");
    t.feed(b"\x1b[?1006h");
    assert_eq!(
        t.report(pos, Action::Release, button, Default::default())
            .unwrap(),
        b"\x1b[<0;121;2m"
    );
}

#[test]
fn scrollback_stays_bounded_and_resize_keeps_current_content() {
    let mut t = session();
    // The Ghostty limit is page-granular. Exercise multiple full pages
    // and verify that old lines are reclaimed, not an exact eviction index.
    assert_eq!(t.vt.scrollback_max_lines().unwrap(), Some(10_000));
    t.vt.set_scrollback_max_lines(Some(100)).unwrap();
    t.feed(&b"hello\r\n".repeat(20_000));
    t.feed(b"end");
    t.resize(32, 5, 8, 18).unwrap();
    t.screen
        .read(&t.vt, |f| {
            assert!(f.history < 10_000, "retained {}", f.history);
            assert_eq!(f.lines.len(), 5);
            assert_eq!(f.lines[4].runs[0].text, "end");
        })
        .unwrap();
}

mod deadlines {
    use crate::{GhosttyTerminal, GhosttyTerminalApi, ghostty_terminal};
    use nsh_core::{element::Root, prelude::*, time::Clock};
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;
    use std::time::{Duration, SystemTime};

    #[component]
    fn TimedView() -> impl IntoElement {
        let terminal = component_ref::<GhosttyTerminal>();
        let label = signal(String::new());
        let button = move |id: &'static str, data: &'static [u8]| {
            view().test_id(id).w(px(50.)).h(px(20.)).on_press(move || {
                let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                api.write_bytes(data);
                label.set(api.0.session.with(|s| super::top(s).0));
            })
        };
        view()
            .child(
                ghostty_terminal()
                    .component_ref(&terminal)
                    .w(px(400.))
                    .h(px(180.)),
            )
            .child(button("hold", b"one\x1b[?2026h\rtwo"))
            .child(button("renew", b"\x1b[?2026l\x1b[?2026h\rsix"))
            .child(button("observe", b""))
            .child(text(move || format!("shown {}", label.get())))
    }

    #[test]
    fn unfinished_batch_times_out_from_the_latest_start() {
        let mut config = EngineConfig::new(Root::of::<TimedView>());
        config.clock = Clock::manual(SystemTime::UNIX_EPOCH);
        config.viewport = size(px(680.), px(420.));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:hold").unwrap();
        app.press("id:hold").unwrap();
        app.run_for(Duration::from_millis(600)).unwrap();
        assert!(app.shows("shown one"));
        app.press("id:renew").unwrap();
        app.run_for(Duration::from_millis(550)).unwrap();
        app.press("id:observe").unwrap();
        assert!(app.shows("shown two"));
        app.run_for(Duration::from_millis(550)).unwrap();
        app.press("id:observe").unwrap();
        assert!(app.shows("shown six"));
    }
}

#[test]
fn rolling_history_keeps_the_tui_at_the_live_edge() {
    use super::{GhosttyTerminal, GhosttyTerminalApi, ghostty_terminal};
    use nsh_core::{element::Root, prelude::*, time::Clock};
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;
    use std::time::{Duration, SystemTime};

    #[component]
    fn Rolling() -> impl IntoElement {
        let terminal = component_ref::<GhosttyTerminal>();
        let count = signal(0);
        view()
            .child(
                ghostty_terminal()
                    .tui(true)
                    .component_ref(&terminal)
                    .w(px(400.))
                    .h(px(180.)),
            )
            .child(
                view()
                    .test_id("push")
                    .w(px(40.))
                    .h(px(20.))
                    .on_press(move || {
                        count.update(|n| *n += 1);
                        let api = terminal.api::<GhosttyTerminalApi>().unwrap();
                        api.write_bytes(&b"history\r\n".repeat(4200));
                        api.write_bytes(
                            format!("current-{}\r\n", count.get_untracked()).as_bytes(),
                        );
                        let all = api.0.cell_api().unwrap().text();
                        // NSH requests 1,000 history lines in addition to the grid.
                        assert_eq!(all.lines().count(), 1010);
                    }),
            )
    }
    let mut config = EngineConfig::new(Root::of::<Rolling>());
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH);
    config.viewport = size(px(680.), px(420.));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:push").unwrap();
    for n in 1..=4 {
        app.press("id:push").unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        assert!(app.shows(&format!("current-{n}")), "batch {n}");
    }
}

#[test]
fn switching_appearance_recolors_existing_ansi_cells_and_preserves_truecolor() {
    use crate::session::rgb8;
    let mut t = session();
    t.feed(b"\x1b[?2031h\x1b[37mA\x1b[97mB\x1b[90mC\x1b[38;2;31;45;117mD");
    for (dark, expected) in [
        (false, [0x5f6068, 0x111214, 0x576881]),
        (true, [0xdce3ef, 0xffffff, 0x778499]),
    ] {
        assert!(t.appearance(dark, &Default::default()).unwrap().is_some());
        let (fg, bg) = crate::default_colors(dark);
        t.screen
            .read(&t.vt, |f| {
                assert_eq!(f.colors.foreground, rgb8(fg));
                assert_eq!(f.colors.background, rgb8(bg));
                for (index, color) in [7, 15, 8].into_iter().zip(expected) {
                    assert_eq!(f.colors.palette[index], rgb8(color));
                }
                assert_eq!(
                    f.lines[0].runs[3].style.fg_color,
                    StyleColor::Rgb(rgb8(0x1f2d75))
                );
            })
            .unwrap();
    }
}

#[test]
fn option_word_motion_respects_application_keyboard_mode() {
    use ghostty_vt::key::Action::Press;
    let mut t = session();
    let alt = nsh_core::keymap::Modifiers {
        alt: true,
        ..Default::default()
    };
    assert_eq!(t.encode("b", "KeyB", alt, Press, true).unwrap(), b"\x1bb");
    assert_eq!(
        t.encode("ArrowLeft", "ArrowLeft", alt, Press, true)
            .unwrap(),
        b"\x1bb"
    );
    assert_eq!(
        t.encode("ArrowRight", "ArrowRight", alt, Press, true)
            .unwrap(),
        b"\x1bf"
    );
    t.feed(b"\x1b[>1u");
    assert_eq!(
        t.encode("ArrowLeft", "ArrowLeft", alt, Press, true)
            .unwrap(),
        b"\x1b[1;3D"
    );
}

#[test]
fn application_colors_survive_theme_changes_until_an_osc_reset() {
    use crate::session::rgb8;
    use nsh_core::prelude::{AdaptiveColor, Tokens};

    let mut tokens = Tokens::default();
    tokens.set_color(
        "terminal-foreground",
        AdaptiveColor::rgb(0x202122, 0xeeeeee),
    );
    tokens.set_color(
        "terminal-background",
        AdaptiveColor::rgb(0xfefdfc, 0x111111),
    );
    tokens.set_color("terminal-cursor", AdaptiveColor::rgb(0x804000, 0xffaa00));
    for i in 0..16 {
        tokens.set_color(
            &format!("terminal-ansi-{i}"),
            AdaptiveColor::rgb(0x112200 + i, 0xeeaa00 + i),
        );
    }
    let mut t = Session::with_tokens(true, false, true, &tokens).unwrap();
    assert_eq!(t.vt.cursor_color().unwrap(), Some(rgb8(0xffaa00)));
    assert_eq!(t.vt.color_palette().unwrap().0[1], rgb8(0xeeaa01));
    t.feed(b"\x1b]4;1;#123456\x07\x1b]10;#ccddff\x07\x1b]11;#102030\x07\x1b]12;#abba12\x07");
    t.appearance(false, &tokens).unwrap();
    assert_eq!(t.vt.fg_color().unwrap(), Some(rgb8(0xccddff)));
    assert_eq!(t.vt.bg_color().unwrap(), Some(rgb8(0x102030)));
    assert_eq!(t.vt.cursor_color().unwrap(), Some(rgb8(0xabba12)));
    assert_eq!(t.vt.color_palette().unwrap().0[1], rgb8(0x123456));
    t.feed(b"\x1b]104;1\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07");
    assert_eq!(t.vt.fg_color().unwrap(), Some(rgb8(0x202122)));
    assert_eq!(t.vt.bg_color().unwrap(), Some(rgb8(0xfefdfc)));
    assert_eq!(t.vt.cursor_color().unwrap(), Some(rgb8(0x804000)));
    for (i, color) in t.vt.color_palette().unwrap().0[..16].iter().enumerate() {
        assert_eq!(*color, rgb8(0x112200 + i as u32));
    }
}
