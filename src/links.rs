//! On explicit clicks only. Ghostty resolves the hyperlink or the
//! soft-wrapped word, without changing the user's selection.
use crate::Session;
use ghostty_vt::{
    selection::{FormatOptions, SelectWordOptions},
    terminal::{Point, PointCoordinate},
};

const BOUNDARIES: &[char] = &[
    ' ', '\t', '\n', '<', '>', '"', '\'', '`', '|', '，', '。', '「', '」',
];

impl Session {
    pub(crate) fn link_at(&self, point: PointCoordinate) -> Option<String> {
        let at = self.vt.grid_ref(Point::Viewport(point)).ok()?;
        let mut bytes = [0u8; 8192];
        let length = at.hyperlink_uri(&mut bytes).ok()?;
        let value = if length != 0 {
            // Never substitute display text for a non-web OSC 8 target.
            std::str::from_utf8(&bytes[..length]).ok()?
        } else {
            let word = self
                .vt
                .select_word(SelectWordOptions::new(at).with_boundary_codepoints(BOUNDARIES))
                .ok()??;
            let opts = FormatOptions::new()
                .with_selection(&word)
                .with_unwrap(true)
                .with_trim(true);
            let length = self.vt.format_selection_buf(opts, &mut bytes).ok()??;
            let raw = std::str::from_utf8(&bytes[..length])
                .ok()?
                .trim_end_matches(['.', ',', ';', ':', '!']);
            let mut text = raw;
            for (left, right) in [('(', ')'), ('[', ']'), ('{', '}')] {
                if let Some(inner) = text.strip_prefix(left) {
                    text = inner.strip_suffix(right).unwrap_or(inner);
                }
            }
            text
        };
        let parts = nsh_core::access::parse_url(value)?;
        (matches!(parts.scheme.as_str(), "http" | "https")
            && !value.chars().any(char::is_whitespace))
        .then(|| value.to_owned())
    }
}

#[test]
fn explicit_targets_win_and_plain_links_survive_wrap_without_mutating_selection() {
    let mut s = Session::new(false, false, false).unwrap();
    s.resize(19, 8, 8, 18).unwrap();
    s.feed(b"\x1b]8;;https://example.org/hidden\x1b\\docs\x1b]8;;\x1b\\\r\n");
    s.feed(b"(https://example.org/a?b=1&c=2).\r\n");
    s.feed(b"\x1b]8;;file:///tmp/test\x1b\\https://example.org\x1b]8;;\x1b\\");
    let link = |x, y| s.link_at(PointCoordinate { x, y });
    assert_eq!(link(2, 0).as_deref(), Some("https://example.org/hidden"));
    assert_eq!(link(4, 2).as_deref(), Some("https://example.org/a?b=1&c=2"));
    assert!(link(3, 3).is_none());
    assert!(s.vt.selection().unwrap().is_none());
}
