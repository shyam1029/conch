# Changelog

All notable changes to Conch are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.1] - 2026-12-27

Keyboard shortcuts and find: every shortcut can be changed in the config file, iTerm2's Natural
Text Editing keys are on by default, iTerm2's shortcuts Conch lacked are in (⌘K, ⌘↩, ⌘[ / ⌘],
⌘⇧W, scrolling, ⌘E), find searches with regular expressions, and each pane has a scrollbar that
marks every match.

### Added

- **Keyboard:** every shortcut can be changed with `[keybind]` in the config file, and iTerm2's
  Natural Text Editing keys (⌥←/⌥→ by word, ⌘←/⌘→ to the ends of the line, ⌥⌫ and ⌘⌫ to delete)
  are now on by default. They work inside full-screen programs too, as in iTerm2 and Ghostty
  (⌘← sends ^A, the tmux prefix for some people; ⌥← sends `ESC b`); programs using the kitty
  keyboard protocol get the raw keys, and `keybind-preset = "none"` turns them off, globally or
  per profile. Rebinding copy, paste or select-all moves them in the find field too, and the Edit
  menu no longer has "Paste and Match Style".
- **More shortcuts:** ⌘K keeps the line you're on (or the whole prompt) and erases everything
  above it, including the scrollback; in vim or less it clears the scrollback. Clear Scrollback is
  beside it in the Edit menu; ⌘↩ toggles full screen; ⌘[ / ⌘] go to the previous or next pane;
  ⌘⇧W closes the window; ⌘Home, ⌘End, ⌘PgUp, ⌘PgDn, ⇧PgUp and ⇧PgDn scroll (full-screen programs
  still get ⇧PgUp / ⇧PgDn); ⌘E finds the selection; ⌘⇧↑ / ⌘⇧↓ jump between commands like
  ⌘↑ / ⌘↓. ⇧PgUp and ⇧PgDn used to reach programs outside full screen too.
- **Regex find:** a `.*` button in the find bar (⌥⌘R) searches with a regular expression, across
  wrapped lines.
- **Scrollbar:** each pane has one, following macOS's "Show scroll bars" setting, with a mark for
  every find match (click to go there). `scrollbar = "never"` turns it off.

## [0.3.0] - 2026-12-27

Command blocks: Conch knows where each command, its output and its exit status are. Jump between
commands, copy a command or its output, see failures and durations at a glance, get notified when
a long command finishes out of sight, ⌘-click links, and let programs use the clipboard (reads
ask first).

### Added

- **Shell integration:** the login shell reports where each prompt, command and output starts
  (OSC 133) and which folder it's in (OSC 7), with nothing to set up for zsh, fish and bash 4+
  (macOS's `/bin/bash` needs one line, see the README). `shell-integration = "none"` turns it off.
- **Commands:** ⌘↑ / ⌘↓ jump between prompts, Select Output (⌘⇧A) selects the last command's
  output, and Copy Command / Copy Output are in the Edit and right-click menus.
- **Command blocks and notifications:** a separator, status bar and duration for each command
  (`command-blocks`); macOS notifications for long commands that finish out of sight
  (`notify-after`) and for programs that ask (OSC 9 / 777, `program-notifications`).
- **Links:** ⌘-hover underlines URLs and hyperlinks (OSC 8) and shows where they go, ⌘-click
  opens them, and the right-click menu has Copy Link. These ask first: anything but web, mail and
  local file links, a hyperlink that shows one site and goes to another, and files that aren't
  text, images, PDFs or media (folders are shown in Finder).
- **Clipboard for programs:** OSC 52, iTerm2's Copy and the kitty clipboard protocol. Programs
  may write (`clipboard-write`) and are asked about before reading (`clipboard-read`).

### Fixed

- Programs using the kitty keyboard protocol now hear the Caps Lock key when they ask for all keys.
- Full-screen and minimised windows are reopened as they were.
- A split pane without focus dims toward its own profile's theme, and a link's label uses it too.
- Copy Command no longer includes bash's `> ` continuation prompts.
- fish 3 keeps its marks when the prompt is defined again during a session.
- zsh with `no_prompt_percent` and bash with `shopt -u promptvars` no longer show the marks' code
  as text.

## [0.2.0] - 2026-12-26

A daily driver: a config file, themes and fonts, tabs and splits, profiles, find, and windows that
come back. The first public pre-release: an unsigned build for Apple Silicon, macOS 14 or later
(see the README for opening it the first time).

### Added

- **Config file** `~/.config/conch/config.toml` (or under `$XDG_CONFIG_HOME`), created on first
  launch with every option explained; mistakes are reported with their line and column, and the
  rest still applies. **Saving applies it at once** to every terminal (Conch > Reload Config,
  ⌘⇧, does too; Open Config File, ⌘,).
- **Fonts:** `font-family`, `font-size`, `window-padding`; ⌘+ / ⌘− / ⌘0 change the text size in
  one terminal. **Ligatures** for fonts that have them (`font-ligatures`).
- **Themes:** 10 built in (Catppuccin Latte and Mocha, GitHub Light and Dark Default, One Half
  Light and Dark, Rose Pine Dawn and Rose Pine, TokyoNight Day and TokyoNight), your own in
  Ghostty's theme format, and a `light:…,dark:…` pair that follows the system appearance.
- **Windows and tabs:** File > New Window (⌘N) sized by `window-columns` × `window-rows`, native
  macOS tabs (⌘T, ⌘⇧[ / ⌘⇧], ⌘1–9); the title shows the running program; closing or quitting
  asks first while programs are running.
- **Splits:** Split Right (⌘D) and Split Down (⌘⇧D), draggable dividers, moving between panes
  (⌘⌥ arrows), zoom (⌘⇧↵), dimmed unfocused panes (`unfocused-split-opacity`).
- **Find** in the scrollback (⌘F, ⌘G / ⌘⇧G), with every match highlighted.
- **Profiles:** `[profile.<name>]` sections with their own font, theme, command, folder and
  environment; `default-profile`; File > New Tab / New Window with Profile.
- **Restoring windows:** the windows, tabs and splits open when Conch quits come back at launch,
  each terminal in the folder it was in, with a new shell (`restore-windows`).
- **Selection and mouse:** Edit > Select All (⌘A); a right-click (or Control-click) menu with
  Copy, Paste, Select All, Split and Find; dragging a selection past the edge scrolls; sideways
  scrolling for programs that track the mouse.
- **Keys:** with the kitty keyboard protocol, unused ⌘ combinations and lone modifier keys are
  reported to programs that ask; Return after a Korean syllable commits it and sends Return.
- **App icon.**

### Changed

- Input to the shell never blocks, and at most 4 MB waits for a program that isn't reading; a
  paste past that is refused with a notice.
- Bracketed paste a crashed program left on is turned off when the shell is back.

### Fixed

- A starting terminal no longer takes the focus from another one.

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

[0.3.1]: https://github.com/shyam1029/conch/releases/tag/v0.3.1
[0.3.0]: https://github.com/shyam1029/conch/releases/tag/v0.3.0
[0.2.0]: https://github.com/shyam1029/conch/releases/tag/v0.2.0
[0.1.0]: https://github.com/shyam1029/conch/releases/tag/v0.1.0
