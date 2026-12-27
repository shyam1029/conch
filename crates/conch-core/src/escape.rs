//! Whether program output stopped inside an escape sequence, so Conch doesn't feed the terminal
//! sequences of its own into the middle of one (which would cut the program's short).

/// What the output so far still waits for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tail {
    /// Nothing: between sequences.
    #[default]
    Clean,
    /// After ESC (and any intermediate bytes), the final byte.
    Escape,
    /// Inside `ESC [`, the final byte.
    Control,
    /// Inside OSC, DCS and the other strings, BEL or `ESC \`.
    Text,
}

impl Tail {
    /// The state after `output`. Only what follows its last ESC matters, so only that is read.
    pub(crate) fn after(self, output: &[u8]) -> Self {
        let (mut tail, rest) = match output.iter().rposition(|&byte| byte == 0x1b) {
            Some(escape) => (Self::Escape, &output[escape + 1..]),
            None => (self, output),
        };
        for &byte in rest {
            tail = match (tail, byte) {
                (Self::Escape, b'[') => Self::Control,
                (Self::Escape, b']' | b'P' | b'_' | b'^' | b'X') => Self::Text,
                // Each one's final byte; CAN and SUB abandon any sequence.
                (Self::Clean, _)
                | (_, 0x18 | 0x1a)
                | (Self::Text, 0x07)
                | (Self::Escape, 0x30..=0x7e)
                | (Self::Control, 0x40..=0x7e) => Self::Clean,
                (waiting, _) => waiting,
            };
        }
        tail
    }
}

#[cfg(test)]
mod tests {
    use super::Tail;

    #[test]
    fn only_finished_sequences_are_clean() {
        for clean in [
            "text",
            "\x1b[31mred",
            "\x1b]0;title\x07",
            "\x1b]133;D\x1b\\",
            "\x1b(B",
            "\x1bM",
            "\x1b[1;\x18",
        ] {
            assert_eq!(
                Tail::Clean.after(clean.as_bytes()),
                Tail::Clean,
                "{clean:?}"
            );
        }
        for half in ["a\x1b", "\x1b[1;3", "\x1b]133;D", "\x1bP$q", "\x1b("] {
            assert_ne!(Tail::Clean.after(half.as_bytes()), Tail::Clean, "{half:?}");
        }
    }

    #[test]
    fn a_sequence_can_end_in_a_later_chunk() {
        let title = Tail::Clean.after(b"\x1b]0;a long");
        assert_eq!(title.after(b" title"), Tail::Text);
        assert_eq!(title.after(b" title\x07$ "), Tail::Clean);
        assert_eq!(Tail::Clean.after(b"\x1b]0;x\x1b").after(b"\\"), Tail::Clean);
        assert_eq!(Tail::Clean.after(b"\x1b[3").after(b"1m"), Tail::Clean);
    }
}
