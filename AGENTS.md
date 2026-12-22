# nsh-ghostty

Keep this Rust binding small. Ghostty owns emulation and encoding. NSH handles native input and drawing. Herdrlet owns connections, shortcuts and clipboard policy. Keep Core and agent-specific behavior out of the library.

- Inspect relevant pinned sources before changing behavior. Add regression cases at the failing layer and preserve exact byte assertions.
- Run the [binding checks](README.md#build-and-test) once per change. Prefer local checks. Manual macOS CI is an alternative. For drag changes, cover focus, both directions, Shift and final release cells.
- Herdrlet owns the single-frame regression in nested scroll views and the [client checks](https://github.com/minifish-org/herdrlet/blob/main/docs/agent-checks.md). Exercise affected clients once, with `--binding ../nsh-ghostty` or the matching Git pin. Use a private Core and synthetic data. Never touch personal sessions or the personal clipboard.
- Publish only on request. Pin changed binding code in Herdrlet after pushing it. Never commit local path overrides.
