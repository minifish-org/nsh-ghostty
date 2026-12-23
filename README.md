# nsh-ghostty

A small Rust binding between [NSH](https://github.com/longbridge/nsh) and
[libghostty-vt](https://github.com/ghostty-org/ghostty) for
[Herdrlet](https://github.com/minifish-org/herdrlet). Herdrlet pins this
independent repository by commit. Its API follows the needs of that client.

## Contract

Each attachment mounts one keyed `ghostty_terminal()` component. Set the
frontend and clipboard policy at mount. After layout, use
`GhosttyTerminalApi::write_bytes` for Core's initial paint and subsequent
ordered bytes. A write may split a UTF-8 sequence or contain several frames.
Use `CellMetrics::measure(tui, font_size)` for the default family or pass
the same monospaced family list to `.font_family(...)` and
`CellMetrics::measure_with_family(tui, font_size, family)` for a custom
Canvas font. These measurements use logical points. Use
`metrics.pixels(scale)` for the physical cell size sent to Core. The default
geometry is still available as `cell_width(tui)` and `LINE_HEIGHT`. In a TUI
pane, allow `TUI_SCROLLBAR_COLS` extra columns for NSH's scrollbar so
the grid stays the same width when scrollback appears.

- Ghostty owns the grid, scrollback, VT modes, key and mouse encoding,
  selection, search and inline graphics. A single render state captures
  complete frames, including synchronized updates inside the same write.
- NSH provides native input, composition, Canvas drawing and the TUI's
  cell-based terminal widget. The TUI uses the same Ghostty session via
  `TerminalEmulator`. It supports application cursor keys and bracketed
  paste. When the program requests mouse reports, the TUI forwards wheel
  events through Ghostty. NSH 0.10.0 dispatches `on_wheel` in the TUI.
  Without mouse reporting, NSH handles normal scrollback.
  Full Kitty keyboard reporting is unavailable in the TUI.
- Ghostty decodes live inline Kitty images. File and shared-memory
  transfers stay disabled. Native views place RGBA buffers between Canvas
  layers and keep the displayed image until its replacement loads. The
  TUI samples the visible image into colored half-blocks behind or above
  text according to the placement. It needs no graphics protocol in the
  outer terminal. True color gives the closest match.
- `Input` carries user bytes. `Reply` carries automatic terminal responses.
  Keep them separate when forwarding them to Core. `Resize` reports the
  initial grid and subsequent changes. `ClipboardWrite` is opt-in and
  accepts plain text for the system clipboard. The host decides whether
  to apply it. `Failure` reports a terminal error to the host.
- Set `external_reports(true)` at mount if the host handles focus and
  appearance. Use `FocusChanged`, the resolved palette and the measured cell
  size for Core's out-of-band reports. This suppresses duplicate in-band
  focus and theme notifications.
- NSH root tokens `terminal-foreground`, `terminal-background`,
  `terminal-cursor` and `terminal-ansi-0` through `terminal-ansi-15` set
  adaptive defaults. Absent colors retain the binding palette
  (`default_colors(dark)` for text and background). The cursor defaults to
  the text color. Program overrides survive a theme change until their OSC
  reset. Canvas uses NSH's `selection` token for selection and Find.
- For one active terminal in a true-color NSH TUI, install `TuiPalette`
  on the root registry and call `resolve` on the visible terminal cells
  before flushing. NSH 0.10 maps text to named hues, so the binding
  identifies foreground/background pairs through literal cell fills.
  The table holds up to 65,535 pairs. Additional pairs use the current
  defaults. Live image rows reuse a separate set of fills so animations
  do not consume the scrollback palette. Without this opt-in, NSH handles
  the host's color depth.
- In `read_only` mode, input, replies and clipboard writes stay disabled.
  Layout events still describe the local grid. The host must follow the
  observed stream's dimensions and withhold resize requests.
- Canvas and true-color TUI views can set `minimum_contrast` for text with one default and
  one explicit color. The default of 1 preserves the program's colors.
  The adjustment affects drawing only. Explicit foreground/background
  pairs and block graphics stay unchanged.
- Canvas supports live `font_size` and `font_family` changes, Shift-click selection extension
  and drag autoscroll. Command-click emits `OpenLink` for HTTP(S) URLs
  resolved from OSC 8 or visible text. The host decides whether to open them.
  The host can set `option_as_alt` reactively for either Option key on
  macOS. It defaults to native text entry.
- Herdrlet owns attachment identity, transport, flow control and the
  clipboard policy. Unmounting discards local view state. Herdr Core owns
  the PTY and process lifetime.

The [component test](tests/widget.rs) exercises the public interface on
both paths without starting a shell or connecting to a server.

For changes visible in Herdrlet, run the relevant
[client checks](https://github.com/minifish-org/herdrlet/blob/main/docs/agent-checks.md)
once in Herdrlet, against this checkout or the matching Git pin.

## Build and test

Use rustup with the checked-in Rust 1.97.0 toolchain. On Apple Silicon
install the Xcode command line tools. On Linux install a C toolchain,
`pkg-config` and Zig 0.17.0. The first build needs access to Ghostty's
build inputs. Run these binding checks once, locally or with **Actions →
Terminal binding → Run workflow**. The workflow only checks this crate.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

[NSH 0.10.0](https://github.com/longbridge/nsh/releases/tag/v0.10.0)
and the `ghostty-vt` 0.9.0 bindings use Apache-2.0.
They link to libghostty-vt 1.0.1 under MIT. See
[Herdrlet's integration notes](https://github.com/minifish-org/herdrlet/blob/main/docs/integration.md)
for platform checks and instructions for using a real Core.

## License

[Apache-2.0](LICENSE)
