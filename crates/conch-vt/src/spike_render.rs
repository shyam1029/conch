//! SPIKE S1 (M1 T0) — render-state semantics. Throwaway experiment, never merged.
//! Run: cargo nextest run -p conch-vt spike_ --no-capture
#![allow(clippy::undocumented_unsafe_blocks, clippy::cast_possible_truncation)]

use std::ptr;
use std::time::Instant;

use conch_vt_sys as sys;

use crate::Terminal;

struct Rs {
    state: sys::GhosttyRenderState,
    rows: sys::GhosttyRenderStateRowIterator,
    cells: sys::GhosttyRenderStateRowCells,
}

// Spike only: moved between threads in the cross-thread experiment.
unsafe impl Send for Rs {}

impl Rs {
    fn new() -> Self {
        let mut rs = Rs { state: ptr::null_mut(), rows: ptr::null_mut(), cells: ptr::null_mut() };
        unsafe {
            assert_eq!(sys::ghostty_render_state_new(ptr::null(), &raw mut rs.state), 0);
            assert_eq!(sys::ghostty_render_state_row_iterator_new(ptr::null(), &raw mut rs.rows), 0);
            assert_eq!(sys::ghostty_render_state_row_cells_new(ptr::null(), &raw mut rs.cells), 0);
        }
        rs
    }
    fn begin(&mut self, t: &mut Terminal) {
        assert_eq!(unsafe { sys::ghostty_render_state_begin_update(self.state, t.raw()) }, 0);
    }
    fn end(&mut self) {
        assert_eq!(unsafe { sys::ghostty_render_state_end_update(self.state) }, 0);
    }
    fn update(&mut self, t: &mut Terminal) {
        self.begin(t);
        self.end();
    }
    fn clean(&mut self) {
        assert_eq!(unsafe { sys::ghostty_render_state_clean(self.state) }, 0);
    }
    fn dirty(&self) -> &'static str {
        let mut d: sys::GhosttyRenderStateDirty = 99;
        unsafe {
            sys::ghostty_render_state_get(self.state, sys::GHOSTTY_RENDER_STATE_DATA_DIRTY, (&raw mut d).cast());
        }
        match d {
            sys::GHOSTTY_RENDER_STATE_DIRTY_FALSE => "FALSE",
            sys::GHOSTTY_RENDER_STATE_DIRTY_PARTIAL => "PARTIAL",
            sys::GHOSTTY_RENDER_STATE_DIRTY_FULL => "FULL",
            _ => "?",
        }
    }
    fn populate_rows(&mut self) {
        let r = unsafe {
            sys::ghostty_render_state_get(
                self.state,
                sys::GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
                (&raw mut self.rows).cast(),
            )
        };
        assert_eq!(r, 0);
    }
    fn dirty_rows(&mut self) -> Vec<u16> {
        self.populate_rows();
        let mut out = Vec::new();
        let mut y: u16 = 0;
        while unsafe { sys::ghostty_render_state_row_iterator_next_dirty(self.rows, &raw mut y) } {
            out.push(y);
        }
        out
    }
    /// Text of every row (trailing spaces trimmed).
    fn text(&mut self) -> Vec<String> {
        self.populate_rows();
        let mut lines = Vec::new();
        while unsafe { sys::ghostty_render_state_row_iterator_next(self.rows) } {
            let r = unsafe {
                sys::ghostty_render_state_row_get(
                    self.rows,
                    sys::GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                    (&raw mut self.cells).cast(),
                )
            };
            assert_eq!(r, 0);
            let mut line = String::new();
            while unsafe { sys::ghostty_render_state_row_cells_next(self.cells) } {
                let mut cps = [0_u32; 8];
                let mut buf = sys::GhosttyCodepointBuffer { ptr: cps.as_mut_ptr(), cap: 8, len: 0 };
                unsafe {
                    sys::ghostty_render_state_row_cells_get(
                        self.cells,
                        sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF,
                        (&raw mut buf).cast(),
                    );
                }
                if buf.len == 0 {
                    line.push(' ');
                } else {
                    for &cp in &cps[..buf.len.min(8)] {
                        line.push(char::from_u32(cp).unwrap_or('?'));
                    }
                }
            }
            lines.push(line.trim_end().to_owned());
        }
        lines
    }
}

impl Drop for Rs {
    fn drop(&mut self) {
        unsafe {
            sys::ghostty_render_state_row_cells_free(self.cells);
            sys::ghostty_render_state_row_iterator_free(self.rows);
            sys::ghostty_render_state_free(self.state);
        }
    }
}

fn term() -> Terminal {
    Terminal::new(40, 8).expect("terminal")
}

#[test]
fn spike_first_update_is_full_and_text_reads_back() {
    let mut t = term();
    t.write(b"hello\r\nworld");
    let mut rs = Rs::new();
    rs.update(&mut t);
    println!("S1.1 first update dirty = {}", rs.dirty());
    let text = rs.text();
    println!("S1.1 rows = {}, row0={:?} row1={:?}", text.len(), text[0], text[1]);
    assert_eq!(rs.dirty(), "FULL");
    assert_eq!(&text[..2], &["hello", "world"]);
}

#[test]
fn spike_partial_after_clean_marks_only_written_row() {
    let mut t = term();
    let mut rs = Rs::new();
    rs.update(&mut t);
    rs.clean();
    t.write(b"\x1b[3;1Hrow three");
    rs.update(&mut t);
    let rows = rs.dirty_rows();
    println!("S1.2 after clean + write row 3: dirty={} rows={rows:?}", rs.dirty());
    rs.clean();
    rs.update(&mut t);
    println!("S1.2 no change: dirty={} rows={:?}", rs.dirty(), rs.dirty_rows());
}

#[test]
fn spike_do_row_flags_accumulate_without_clean() {
    let mut t = term();
    let mut rs = Rs::new();
    rs.update(&mut t);
    rs.clean();
    t.write(b"\x1b[2;1Hrow two");
    rs.update(&mut t); // NOT cleaned
    let first = rs.dirty_rows();
    t.write(b"\x1b[5;1Hrow five");
    rs.update(&mut t);
    let second = rs.dirty_rows();
    println!("S1.3 update1 dirty rows={first:?}; update2 (no clean between) dirty={} rows={second:?}", rs.dirty());
}

#[test]
fn spike_second_render_state_misses_consumed_rows() {
    let mut t = term();
    let mut a = Rs::new();
    let mut b = Rs::new();
    a.update(&mut t);
    a.clean();
    b.update(&mut t);
    b.clean();
    t.write(b"\x1b[4;1Hrow four");
    a.update(&mut t);
    b.update(&mut t);
    println!(
        "S1.4 A dirty={} rows={:?} | B dirty={} rows={:?} | B text row3={:?}",
        a.dirty(),
        a.dirty_rows(),
        b.dirty(),
        b.dirty_rows(),
        b.text()[3]
    );
}

#[test]
fn spike_begin_on_one_thread_end_and_read_on_another() {
    let mut t = term();
    t.write(b"before");
    let mut rs = Rs::new();
    rs.begin(&mut t);
    // Hand the half-updated state to another thread; keep writing to the terminal meanwhile.
    let reader = std::thread::spawn(move || {
        rs.end();
        let text = rs.text();
        (rs, text)
    });
    for _ in 0..200 {
        t.write(b"\r\nafter-after-after");
    }
    let (_rs, text) = reader.join().expect("reader thread");
    println!("S1.5 row0 read on other thread = {:?} (expect \"before\")", text[0]);
    assert_eq!(text[0], "before");
}

#[test]
fn spike_begin_update_cost_full_screen_200x60() {
    let mut t = Terminal::new(200, 60).expect("terminal");
    let mut rs = Rs::new();
    rs.update(&mut t);
    rs.clean();
    let screen: String = (0..60).map(|i| format!("\x1b[{};1H\x1b[3{}m{}", i + 1, i % 8, "x".repeat(200))).collect();
    let mut begin_total = 0u128;
    let mut end_total = 0u128;
    let n = 200;
    for _ in 0..n {
        t.write(screen.as_bytes());
        let s = Instant::now();
        rs.begin(&mut t);
        let m = Instant::now();
        rs.end();
        let e = Instant::now();
        begin_total += (m - s).as_nanos();
        end_total += (e - m).as_nanos();
        rs.clean();
    }
    println!(
        "S1.6 200x60 full-screen change (debug build): begin_update avg {:.1} µs, end_update avg {:.1} µs",
        begin_total as f64 / f64::from(n) / 1000.0,
        end_total as f64 / f64::from(n) / 1000.0
    );
}
