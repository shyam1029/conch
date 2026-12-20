//! Throughput of [`Terminal::write`]: how many bytes of program output per second libghostty-vt
//! turns into terminal state. This is the core of the Performance pillar (ADR-0007): a terminal
//! that can't keep up with `cat bigfile` or a fast-scrolling build log feels slow, however
//! quickly it draws.
//!
//! Run with `cargo bench -p conch-vt`. Each input is generated in code (no data files) and
//! imitates a different kind of real terminal traffic.

use std::fmt::Write as _;
use std::hint::black_box;

use conch_vt::Terminal;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};

/// A large window, like a full-screen terminal on a laptop.
const COLS: u16 = 200;
const ROWS: u16 = 50;

/// Approximate size of each input. Large enough that per-call overhead doesn't matter.
const TARGET_BYTES: usize = 1 << 20;

/// Repeats `make_chunk(i)` for i = 0, 1, 2, … until the input reaches [`TARGET_BYTES`].
/// Whole chunks only, so no escape sequence is cut in half at the end.
fn build(mut make_chunk: impl FnMut(usize, &mut String)) -> Vec<u8> {
    let mut out = String::with_capacity(TARGET_BYTES + 1024);
    let mut i = 0;
    while out.len() < TARGET_BYTES {
        make_chunk(i, &mut out);
        i += 1;
    }
    out.into_bytes()
}

/// Plain ASCII lines, like `cat` on a source file or a log.
fn plain_ascii() -> Vec<u8> {
    build(|i, out| {
        let _ = write!(
            out,
            "{i:>8}  The quick brown fox jumps over the lazy dog. 0123456789 abcdefghij\r\n"
        );
    })
}

/// Every word in its own 24-bit colour, like syntax-highlighted output or `ls --color`.
fn sgr_colours() -> Vec<u8> {
    build(|i, out| {
        let (r, g, b) = (i % 256, (i * 7) % 256, (i * 13) % 256);
        let _ = write!(out, "\x1b[38;2;{r};{g};{b}mword{i}\x1b[0m ");
        if i % 12 == 11 {
            out.push_str("\r\n");
        }
    })
}

/// Accents, CJK and emoji: multi-byte UTF-8 and characters two cells wide.
fn unicode_wide() -> Vec<u8> {
    build(|_, out| {
        out.push_str("héllo wörld · 日本語のテキスト · 中文 · 한국어 · 🙂🚀✨ · ünïcödé\r\n");
    })
}

/// Full-screen redraws positioned with cursor movement, like `vim`, `htop` or a TUI app.
fn cursor_redraw() -> Vec<u8> {
    build(|i, out| {
        let row = i % usize::from(ROWS) + 1;
        let shade = 16 + i % 216;
        // Move to the row, clear it, draw a coloured status segment and some text.
        let _ = write!(
            out,
            "\x1b[{row};1H\x1b[2K\x1b[48;5;{shade}m row {row:>3} \x1b[0m {}",
            "x".repeat(60)
        );
    })
}

fn write_throughput(c: &mut Criterion) {
    let inputs = [
        ("plain_ascii", plain_ascii()),
        ("sgr_colours", sgr_colours()),
        ("unicode_wide", unicode_wide()),
        ("cursor_redraw", cursor_redraw()),
    ];

    let mut group = c.benchmark_group("write");
    for (name, input) in &inputs {
        // Report results as bytes per second (MiB/s), not just time per iteration.
        group.throughput(Throughput::Bytes(
            u64::try_from(input.len()).expect("input fits in u64"),
        ));
        // One terminal per input, reused across iterations: like a real session, it keeps
        // scrolling (and filling scrollback) as output arrives.
        let mut terminal = Terminal::new(COLS, ROWS).expect("terminal");
        group.bench_function(*name, |b| b.iter(|| terminal.write(black_box(input))));
    }
    group.finish();
}

criterion_group!(benches, write_throughput);
criterion_main!(benches);
