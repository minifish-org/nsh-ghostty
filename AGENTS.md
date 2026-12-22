# nsh-ghostty

Keep this Rust binding small. Ghostty owns emulation and encoding. NSH handles native input and drawing. Herdrlet owns connections, shortcuts and clipboard policy. Keep Core and agent-specific behavior out of the library.

- Inspect relevant pinned sources before changing behavior. Add regression cases at the failing layer and preserve exact byte assertions.
- Run affected tests locally with `cargo test --locked`. For Rust changes, check formatting and Clippy. For drag changes, cover focus, both directions, Shift, final release cells and single-frame events in nested scrolling views.
- For changes visible in Herdrlet, use the relevant [consumer checks](https://github.com/minifish-org/herdrlet/blob/main/docs/agent-checks.md) with `--binding ../nsh-ghostty`. Use a private Core and synthetic data. Never touch personal sessions or the personal clipboard.
- macOS CI is manual. Reuse local results for the same code. Publish only on request. Pin changed binding code in Herdrlet after pushing it. Never commit local path overrides.
