# Changelog

All notable changes to Conch are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-25

First pixels: a working terminal window on macOS. Source only; public pre-release builds start
with 0.2.0.

### Added

- **Terminal core** (libghostty-vt 1.1.0 for parsing and screen state, Rust): a session runs the
  login shell in a pseudo-terminal, with the environment terminals set (`TERM=xterm-256color`,
  `COLORTERM=truecolor`, `TERM_PROGRAM=Conch`), and answers programs' queries.
- **Rendering:** CoreText glyphs (fallback fonts for CJK and emoji, colour emoji, grapheme
  clusters as one glyph) in a glyph atlas, drawn with Metal at the display's refresh rate on a
  render thread; cursor shapes and blinking, a hollow cursor when the window isn't focused.
- **Window:** one terminal per window, resizing with the window, closing when the shell exits;
  the app quits after the last window.
- **Keyboard:** keys encoded by libghostty-vt (including the kitty keyboard protocol),
  input methods (Japanese, Chinese, Korean, dead keys, the emoji picker) with the composition
  drawn in place, key repeat instead of the accent picker.
- **Mouse:** mouse reporting for programs that ask (clicks, drags, motion, wheel; X10, UTF-8,
  SGR, urxvt and SGR-pixel formats).
- **Scrolling:** trackpad and wheel scrolling through the scrollback; the wheel scrolls inside
  programs that track the mouse and sends arrow keys on the alternate screen (`less`, `man`);
  new output doesn't pull a scrolled-up view down; typing returns to the bottom.
- **Selection:** drag to select, double-click for a word, triple-click for a line, Shift to select
  in programs that track the mouse; **the selection is copied to the pasteboard when the button
  comes up** (copy-on-select), and Edit > Copy (⌘C) copies it too; typing clears it.
- **Paste:** Edit > Paste (⌘V) with bracketed paste for programs that ask, control characters
  removed, and a confirmation (with a preview) before pasting several lines into a program that
  would run each one as a command.
- **Focus reporting** (mode 1004) for programs that ask (vim, tmux).
- **Secure Keyboard Entry** in the Conch menu: other apps can't read keystrokes while Conch is
  active.
- **Robustness:** a program that stops reading its input can't freeze the terminal (input goes
  through a writer thread with a bounded queue).

[0.1.0]: https://github.com/shyam1029/conch/releases/tag/v0.1.0
