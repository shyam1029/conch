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
- **Find** in the scrollback (⌘F), **Select All**, a right-click menu, copy-on-select.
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

## Keyboard shortcuts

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
| ⌘+ / ⌘− / ⌘0 | Bigger / smaller / normal text (this terminal) |
| ⌘, / ⌘⇧, | Open / reload the config file |

Custom keybindings are planned.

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
