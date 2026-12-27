# Conch

<img src="app/Conch/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" alt="Conch's icon: a pixel-art conch shell with a terminal prompt" width="128" align="right">

A fast, native terminal for macOS. The interface is AppKit, drawing is Metal, and the terminal
itself is a Rust core built on [libghostty-vt](https://ghostty.org) (Ghostty's terminal
emulation library).

> **Pre-release.** Conch 0.x builds are early, and they aren't signed by Apple (see
> [Installing](#installing)). Bug reports are welcome.

## Features

- **Fast and correct:** libghostty-vt parses and keeps the screen; glyphs are drawn with Metal at
  your display's refresh rate. Colour emoji, CJK and fallback fonts, ligatures (`font-ligatures`).
- **Windows, tabs and splits:** native macOS tabs (⌘T), splits (⌘D, ⌘⇧D) with keyboard navigation
  and zoom, and **your windows, tabs and splits come back** when you reopen Conch, each terminal
  in the folder it was in.
- **Profiles:** per-profile font, theme, command, folder and environment, from File > New Tab with
  Profile.
- **Themes:** 10 built in (Catppuccin, GitHub, One Half, Rose Pine, TokyoNight, light and dark),
  your own in Ghostty's theme format, and a light/dark pair that follows the system.
- **Commands:** zsh, bash and fish tell Conch where each command and its output are, with
  nothing to set up (shell integration). ⌘↑ / ⌘↓ jump between commands, ⌘⇧A selects the last
  command's output, and Copy Command / Copy Output are in the Edit and right-click menus.
- **Command blocks and notifications:** with shell integration, each command has a separator,
  a status bar (green, red if it failed) and its duration; a long command that finishes out of
  sight, or a program's notification (OSC 9 / 777), reaches Notification Centre.
- **Links:** hold ⌘ over a URL or a program's hyperlink (OSC 8) to underline it and see where
  it goes, ⌘-click to open it, or right-click for Copy Link. A hyperlink that shows one site and
  goes to another asks first, as does any file but text, images, PDFs and media.
- **Clipboard for programs:** tmux, vim and others can copy to your clipboard, also over SSH
  (OSC 52, kitty's protocol); a program that wants to *read* it has to ask you first.
- **Find** in the scrollback (⌘F), with regular expressions (`.*`) and every match marked on the
  scrollbar; **Select All**, a right-click menu, copy-on-select.
- **Your keyboard shortcuts:** every shortcut can be changed in the config file, and iTerm2's
  Natural Text Editing keys (⌥← / ⌥→ by word, ⌘← / ⌘→ to the ends of the line) are on by default;
  ⌘K clears the buffer (see [Keyboard](#keyboard)).
- **Input done right:** input methods (Japanese, Chinese, Korean…) drawn in place, the kitty
  keyboard protocol, Option as Alt, bracketed paste with a confirmation before multi-line pastes
  into a shell, Secure Keyboard Entry.
- **One config file** (`~/.config/conch/config.toml`), applied as soon as you save it.

## Installing

Requirements: **macOS 14 (Sonoma) or later on Apple Silicon.**

1. Download `Conch-<version>.zip` and its `.sha256` file from
   [Releases](https://github.com/shyam1029/conch/releases).
2. Optionally check the download: `shasum -a 256 -c Conch-<version>.zip.sha256`.
3. Unzip it and move **Conch.app** to Applications.
4. **The first time you open it**, macOS says it can't check Conch for malicious software,
   because 0.x builds aren't signed with an Apple Developer ID. To open it anyway:
   - **macOS 15 or later:** open Conch once; in the dialog that says it was blocked, click
     **Done** (not Move to Trash). Then go to **System Settings > Privacy & Security**, scroll
     down to the message about Conch, click **Open Anyway** and confirm with your password.
   - **macOS 14:** Control-click Conch.app in Finder, choose **Open**, then **Open** again.
   - Or, in Terminal: `xattr -dr com.apple.quarantine /Applications/Conch.app`

   You only do this once. Signed and notarized builds are planned for 1.0.

Conch doesn't update itself yet: watch the repository's releases for new versions.

## Configuring

Conch creates `~/.config/conch/config.toml` (or under `$XDG_CONFIG_HOME`) on first launch, with
every option commented out at its default and explained. **Conch > Open Config File** (⌘,) opens
it; saving applies the change to every open terminal. For example:

```toml
font-family = "JetBrains Mono"
font-size = 14
theme = "light:Rose Pine Dawn,dark:Rose Pine"
option-as-alt = "left"

[profile.work]
theme = "TokyoNight"
working-directory = "~/work"
env = { AWS_PROFILE = "work" }
```

Mistakes are reported where they are (line and column), and the rest of the file still applies.

Each pane has a scrollbar, shown as macOS's **Show scroll bars** setting says (System Settings >
Appearance); there's none without history or in full-screen programs. `scrollbar = "never"` turns
it off.

Find (⌘F) marks every match on the scrollbar (click a mark to go there). Its `.*` button (⌥⌘R)
reads the text as a regular expression ([Rust `regex` syntax](https://docs.rs/regex/latest/regex/#syntax)),
ignoring case unless it starts with `(?-i)`; wrapped lines match as one, and the newest 10,000
matches are kept. A plain search with more than 10,000 matches counts them all but marks none.
Use Selection for Find (⌘E) turns `.*` off, to find the selection as it is.

`command-blocks = false` hides the marks around commands. `notify-after` (seconds, 10 by default,
0 is off) sets how long a command must take to notify you, and `program-notifications = false`
ignores programs' own notifications (at most
three a minute from each terminal). Neither notifies about the terminal you're looking at.

`clipboard-write = "deny"` stops programs putting text on the clipboard (up to 1 MB at a time).
`clipboard-read` decides what happens when one asks to read it: `"ask"` (the default) asks you,
`"deny"` refuses (after you deny one, or don't answer, that terminal's requests are refused
unasked for 10 seconds), and `"allow"` hands it over silently, to anything running in the terminal,
including remote programs and the contents of files you print.

### Shell integration

Conch has your login shell report where each prompt, command and output starts (OSC 133) and
which folder it's in (OSC 7). It's automatic for zsh, fish and bash 4 or later: there's nothing
to install, and your own startup files run as usual. `shell-integration = "none"` turns it off.
Profiles with their own `command` aren't changed. (zsh is left as it is on systems whose
`/etc/zshenv` sets `ZDOTDIR`; macOS has no such file.)

macOS's built-in `/bin/bash` (3.2) can't be set up automatically. Add this line at the end of
`~/.bash_profile`:

```sh
[ -r "${CONCH_SHELL_INTEGRATION_DIR-}/bash/conch.bash" ] && . "$CONCH_SHELL_INTEGRATION_DIR/bash/conch.bash"
```

## Keyboard

| Shortcut | Action |
|---|---|
| ⌘N / ⌘T | New window / new tab |
| ⌘W | Close the pane (or tab) |
| ⌘D / ⌘⇧D | Split right / split down |
| ⌘⌥←↑↓→ | Move between panes |
| ⌘⇧↵ | Zoom the pane |
| ⌘⇧[ / ⌘⇧] / ⌘1–9 | Previous / next / a numbered tab |
| ⌘F, ⌘G / ⌘⇧G | Find, next / previous match |
| ⌘C / ⌘V / ⌘A | Copy / paste / select all |
| ⌘↑ / ⌘↓ | Previous / next command (with shell integration) |
| ⌘⇧A | Select the last command's output |
| ⌘⇧↑ / ⌘⇧↓ | Same as ⌘↑ / ⌘↓ |
| ⌘K | Clear: keeps the line you're on (or the whole prompt) and erases everything above it, including the scrollback; in vim or less it clears the scrollback |
| ⌘↩ | Toggle full screen (⌃⌘F works too) |
| ⌘[ / ⌘] | Previous / next pane |
| ⌘⇧W | Close the window with all its tabs |
| ⌘Home / ⌘End | Scroll to the top / bottom (with `terminal-app`, ⌃Home / ⌃End too) |
| ⌘PgUp / ⌘PgDn, ⇧PgUp / ⇧PgDn | Scroll a page (in full-screen programs, ⇧PgUp / ⇧PgDn go to the program) |
| ⌘E | Find the selected text |
| ⌘+ / ⌘− / ⌘0 | Bigger / smaller / normal text (this terminal) |
| ⌘, / ⌘⇧, | Open / reload the config file |
| ⌥← / ⌥→ | Move by word (Natural Text Editing, see below) |
| ⌘← / ⌘→ | Start / end of the line |
| ⌥⌫ / ⌘⌫ / ⌥⌦ | Delete the word before / the line / the word after |

Every shortcut can be changed in the config file. Menus show the keys in effect. Control keys
(⌃⇥ included) go to the program unless you bind them.

The Natural Text Editing keys work inside full-screen programs too, as in iTerm2 and Ghostty:
⌘← sends ^A (the tmux prefix for some people) and ⌥← sends `ESC b`. Programs using the kitty
keyboard protocol get the raw keys instead. `keybind-preset = "none"` turns them off, for
everything or for one profile.

`keybind-preset` picks iTerm2's keys, most of which send text to the program:

- `"natural-text-editing"` (the default): the ⌥ and ⌘ editing keys above.
- `"terminal-app"`: Terminal.app's keys for arrows with ⇧, ⌃ or ⌥, ⇧Home / ⇧End and ⇧F5–F8 (for
  example ⇧↑ sends a plain ↑), with ⌥← / ⌥→ moving by word and ⌃Home / ⌃End scrolling to the top or
  bottom.
- `"none"`: neither.

`[keybind]` sets your own, one `"key" = value` per line. The value is an action, `{ text = "…" }`
to send those characters (TOML escapes such as `\u001b` give control characters), or `"none"` to
unbind the key, which then reaches the program as any unbound key does.

```toml
keybind-preset = "natural-text-editing"

[keybind]
"cmd+shift+t" = "new-tab"
"cmd+t" = "none"
"alt+left" = { text = "\u001b[1;3D" }

[profile.oldserver]
keybind-preset = "none"

[profile.oldserver.keybind]
"alt+up" = { text = "\u001b[1;3A" }
```

A profile can choose its own preset (in place of the top-level one) and its own `keybind`, which
can only send text or be `"none"` (removing a key that sends text): app shortcuts stay the same
everywhere, so the menus are right.
From highest, what counts for a key is the profile's `keybind`, the profile's preset, the
top-level `[keybind]`, the top-level preset, then the defaults.

**Writing a key:** the modifiers `cmd`, `ctrl`, `alt` (or `opt`, `option`) and `shift`, in any
order, then one key, joined with `+`. A printable key is the character it types without modifiers
on your layout (`cmd+k`, `cmd+shift+[`, `cmd++`); digits are the digit row's keys on every layout.
A symbol you type with Shift is written as Shift and the
key (`cmd+shift+[`, not `cmd+{`), except `cmd++`: it, `cmd+=` and `cmd+shift+=` are one key, and
setting any of them replaces all three. The named keys are `left`, `right`, `up`, `down`, `home`, `end`, `pageup`, `pagedown`,
`backspace`, `delete` (forward), `return`, `tab`, `escape`, `space` and `f1` to `f20`.

**Actions:**

| Group | Actions |
|---|---|
| Windows and tabs | `new-window`, `new-tab`, `close` (pane or tab), `close-window`, `previous-tab`, `next-tab`, `select-tab-1` … `select-tab-8`, `select-last-tab`, `toggle-full-screen` |
| Splits | `split-right`, `split-down`, `select-pane-left`, `select-pane-right`, `select-pane-up`, `select-pane-down`, `previous-pane`, `next-pane`, `zoom-pane` |
| Text | `copy`, `paste`, `select-all`, `find`, `find-next`, `find-previous`, `use-selection-for-find`, `font-bigger`, `font-smaller`, `font-reset` |
| Commands | `previous-command`, `next-command`, `select-output`, `copy-output`, `copy-command` |
| Scrolling | `scroll-line-up`, `scroll-line-down`, `scroll-page-up`, `scroll-page-down`, `scroll-to-top`, `scroll-to-bottom` |
| Clearing | `clear-buffer`, `clear-scrollback` |
| Config | `open-config`, `reload-config` |

A program using the kitty keyboard protocol (Neovim, Helix) gets the keys that send text,
`previous-command`, `next-command`, `select-output`, the scrolling actions, and any key without
⌘, unless the shell is at its prompt; other actions on ⌘ keys, such as `new-tab`, always go to
Conch. While an input
method is composing, only actions on ⌘ keys apply. A bound key wins over `option-as-alt`.
Full-screen programs (the alternate screen) have no history, so scrolling keys go to them.

`clear-buffer` keeps the line you're on (or the whole prompt, with shell integration) and erases
everything above it, including the scrollback; nothing is sent to the program. In vim or less, and
in a program that keeps part of the screen still (scroll margins), it clears the scrollback only.
`clear-scrollback` (no key by default) always erases just the scrollback. `toggle-full-screen`
has no menu item of its own: the View menu's Enter Full Screen (⌃⌘F) does the same.
`use-selection-for-find` searches for the selection's first line.

Rebinding `copy`, `paste` or `select-all` moves them in the find field too. The Edit menu no longer
has "Paste and Match Style" (a terminal pastes plain text anyway).

## Building from source

You need Xcode 26 or later (with its command-line tools), [rustup](https://rustup.rs) (the pinned toolchain
installs itself from `rust-toolchain.toml`) and `minisign` (`brew install minisign`, to verify the
libghostty-vt download).

```sh
git clone https://github.com/shyam1029/conch && cd conch
scripts/fetch-libghostty.sh       # downloads and verifies libghostty-vt into vendor/
xcodebuild -project app/Conch.xcodeproj -target Conch -configuration Release build
open app/build/Release/Conch.app
```

The Xcode build compiles the Rust core first (`scripts/build-rust-for-xcode.sh`). Tests:
`cargo nextest run --workspace` (or `cargo test`) for Rust, and
`xcodebuild test -project app/Conch.xcodeproj -scheme Conch -destination 'platform=macOS'` for
Swift.

## Credits and licence

Conch is MIT-licensed ([LICENSE](LICENSE)). It's built on
[libghostty-vt](https://ghostty.org) by Mitchell Hashimoto and the Ghostty contributors, and many
Rust crates; their notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), and come with
the app. The built-in themes come from
[iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes)
([notice](crates/conch-config/themes/THIRD_PARTY.md)).
