# Licence files of third-party code built into Conch

`scripts/gen-notices.sh` puts these into `THIRD_PARTY_NOTICES.md` (with the licence files the Rust
crates ship themselves). Each was copied from the project at the version Conch builds with:

| Folder | Project | Copied from |
|---|---|---|
| `libghostty-vt/` | libghostty-vt 1.1.0 (Ghostty) | ghostty-org/ghostty, tag `vt-1.1.0` |
| `simdutf/` | simdutf 9.0.0, built into libghostty-vt | simdutf/simdutf, tag `v9.0.0` |
| `highway/` | Highway 1.2.0, built into libghostty-vt | google/highway, commit `66486a10623f` (as Ghostty pins) |
| `wuffs/` | Wuffs 0.4.0-alpha.10, built into libghostty-vt | google/wuffs, tag `v0.4.0-alpha.10` |
| `uucode/` | uucode, built into libghostty-vt | jacobsandlund/uucode, commit `1fb73433bba5` (as Ghostty pins) |
| `zig/` | Zig 0.17.0 (its compiler-rt is built into libghostty-vt) | codeberg.org/ziglang/zig, tag `0.17.0` |
| `rust/` | the Rust standard library 1.100.0 | rust-lang/rust, tag `1.100.0` |
| `objc2/` | objc2 and its framework crates (published without licence files) | madsmtm/objc2: `LICENSE.md` at tag `objc2-0.6.5`; the licence texts (`LICENSE-*.txt`) from commit `7ae07cf7fd23`, as that version has none |
| `swift-bridge/` | swift-bridge (published without licence files) | chinedufn/swift-bridge, tag `0.1.59` |

When a dependency's version changes, copy its files again from the new version and update this
table.
