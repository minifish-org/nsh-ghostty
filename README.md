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
Use `cell_width` and `LINE_HEIGHT` when sizing the first attachment. In a
TUI pane, allow `TUI_SCROLLBAR_COLS` extra columns for NSH's scrollbar so
the grid stays the same width when scrollback appears.

- Ghostty owns the grid, scrollback, VT modes, key and mouse encoding,
  selection, search and inline graphics. A single render state captures
  complete frames, including synchronized updates inside the same write.
- NSH provides native input, composition, Canvas drawing and the TUI's
  cell-based terminal widget. The TUI uses the same Ghostty session via
  `TerminalEmulator`. It supports application cursor keys and bracketed
  paste. When the program requests mouse reports, the TUI forwards wheel
  events through Ghostty. This requires a TUI backend that dispatches
  `on_wheel`. Otherwise NSH handles normal scrollback.
  The TUI does not display Kitty graphics or implement the full Kitty
  keyboard protocol.
- `Input` carries user bytes. `Reply` carries automatic terminal responses.
  Keep them separate when forwarding them to Core. `Resize` reports the
  initial grid and subsequent changes. `ClipboardWrite` is opt-in and
  accepts plain text for the system clipboard. The host decides whether
  to apply it. `Failure` reports a terminal error to the host.
- Herdrlet owns attachment identity, transport, flow control and the
  clipboard policy. Unmounting the component discards local view state. Herdr Core
  owns the PTY and process lifetime.

The [component test](tests/widget.rs) exercises the public interface on
both paths without starting a shell or connecting to a server.

## Build and test

Use rustup with the checked-in Rust 1.97.0 toolchain. On Apple Silicon
install the Xcode command line tools. On Linux install a C toolchain,
`pkg-config` and Zig 0.17.0. The first build needs access to Ghostty's
build inputs.

```sh
cargo build --locked
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

NSH 0.7.0 and the `ghostty-vt` 0.9.0 bindings use Apache-2.0.
They link to libghostty-vt 1.0.1 under MIT. See
[Herdrlet's integration notes](https://github.com/minifish-org/herdrlet/blob/main/docs/integration.md)
for platform checks and instructions for using a real Core.

## License

[Apache-2.0](LICENSE)
