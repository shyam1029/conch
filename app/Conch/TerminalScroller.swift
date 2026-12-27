import AppKit

/// A pane's scrollbar: a native scroller in the system's style (overlay on trackpads, always
/// shown with a mouse), with a mark for every find match. An overlay one shows while the view
/// scrolls or the pointer is over it, then fades and lets clicks through; the marks then stay in
/// a thin strip at the pane's edge (see `strip`).
@MainActor
final class TerminalScroller: NSScroller {
    /// Without this AppKit gives a subclass the legacy style only.
    override class var isCompatibleWithOverlayScrollers: Bool { true }

    /// The width it takes from the text: none as an overlay, or without a scrollbar.
    static var reservedWidth: CGFloat {
        AppConfig.shared.showScrollbar && NSScroller.preferredScrollerStyle == .legacy ? width : 0
    }

    static var width: CGFloat {
        NSScroller.scrollerWidth(for: .regular, scrollerStyle: NSScroller.preferredScrollerStyle)
    }

    /// The terminal it scrolls.
    weak var terminal: TerminalView?
    private var position = ScrollbarMath.Position()
    private var marks: [UInt32] = []
    private var selectedMark: UInt32?
    /// The rows in all when the marks were made.
    private var markTotal: UInt64 = 0
    /// The generation of `marks` (see `TerminalView.searchMarks`).
    private(set) var markGeneration: UInt64 = 0
    /// The marks' pixel rows, kept until the marks or the track's height change.
    private var markPixels: (height: Int, rows: [Int])?
    private var fadeTimer: Timer?
    private var dragging = false
    private var hovered = false
    /// An overlay scroller that can't be seen: still there for the pointer to reveal.
    private var faded = true
    /// The marks while an overlay scroller is faded, a sliver of the text's right edge; the
    /// pane places it. Never takes clicks.
    let strip: NSView
    static let stripWidth: CGFloat = 4
    /// The marks, in a view of their own: AppKit's track would paint over them in `draw(_:)`.
    private let markView = MarkView()

    init(terminal: TerminalView) {
        self.terminal = terminal
        let strip = MarkView()
        self.strip = strip
        // Taller than wide makes it vertical.
        super.init(frame: NSRect(x: 0, y: 0, width: 16, height: 100))
        isEnabled = true
        isHidden = true
        target = self
        action = #selector(scrolled(_:))
        setAccessibilityLabel("Scrollback")
        addTrackingArea(
            NSTrackingArea(
                rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                owner: self))
        strip.isHidden = true
        strip.draw = { [weak self] in
            self?.drawMarks(width: Self.stripWidth, inset: 0, selectedInset: 0)
        }
        markView.draw = { [weak self] in
            guard let self else { return }
            self.drawMarks(width: self.markView.bounds.width, inset: 4, selectedInset: 1)
        }
        markView.frame = bounds
        markView.autoresizingMask = [.width, .height]
        addSubview(markView)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("scrollers are made in code")
    }

    /// Takes the marks, if they changed.
    func setMarks(_ list: MarkList) {
        markGeneration = list.generation()
        marks = Array(list.rows())
        markTotal = list.total()
        let selected = list.selected()
        selectedMark = selected < 0 ? nil : UInt32(clamping: selected)
        markPixels = nil
        needsDisplay = true
        markView.needsDisplay = true
        strip.needsDisplay = true
        showStrip()
    }

    /// Follows the terminal (called on every poll).
    func update(_ new: ScrollbarMath.Position, alternateScreen: Bool) {
        let reveals = ScrollbarMath.reveals(from: position, to: new)
        position = new
        guard AppConfig.shared.showScrollbar, ScrollbarMath.isShown(new, alternateScreen: alternateScreen)
        else {
            hide()
            return
        }
        // While it's being dragged, the knob is the person's.
        if !dragging {
            let knob = ScrollbarMath.knob(new)
            doubleValue = knob.value
            knobProportion = knob.proportion
        }
        if scrollerStyle == .legacy {
            isHidden = false
            show()
        } else if reveals {
            isHidden = false
            show()
            fadeLater()
        } else if isHidden {
            // There's something to scroll now: nothing to see until it's used.
            isHidden = false
            faded = true
            alphaValue = 0
        } else if !faded && fadeTimer == nil {
            // It was legacy until now, or the pointer has left.
            fadeLater()
        }
        showStrip()
    }

    private func showStrip() {
        strip.isHidden = isHidden || scrollerStyle == .legacy || marks.isEmpty
    }

    private func show() {
        faded = false
        // Through the animator, to end a fade under way.
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0
            animator().alphaValue = 1
        }
    }

    private func hide() {
        fadeTimer?.invalidate()
        fadeTimer = nil
        hovered = false
        faded = true
        isHidden = true
        strip.isHidden = true
    }

    /// Fades an overlay scroller out after a second, unless it's in use.
    private func fadeLater() {
        guard scrollerStyle == .overlay else { return }
        // Pushed back rather than made anew: this runs on every step of a scroll.
        if let fadeTimer {
            fadeTimer.fireDate = Date(timeIntervalSinceNow: 1)
            return
        }
        let timer = Timer(timeInterval: 1, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.fade() }
        }
        RunLoop.main.add(timer, forMode: .common)
        fadeTimer = timer
    }

    private func fade() {
        fadeTimer = nil
        guard scrollerStyle == .overlay, !dragging, !hovered else { return }
        faded = true
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.3
            animator().alphaValue = 0
        }
    }

    /// A faded overlay one is out of the way of the text under it; a revealed one takes the
    /// clicks itself, which AppKit's `hitTest` refuses without a scroll view to animate it.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard scrollerStyle == .overlay else { return super.hitTest(point) }
        return !faded && !isHidden && frame.contains(point) ? self : nil
    }

    /// The tracking area works whatever `hitTest` says, so the pointer brings it back.
    override func mouseEntered(with event: NSEvent) {
        hovered = true
        show()
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovered = false
        needsDisplay = true
        fadeLater()
    }

    /// The wheel over the scroller scrolls as over the text.
    override func scrollWheel(with event: NSEvent) {
        terminal?.scrollWheel(with: event)
    }

    /// A click on a mark goes to its match; anything else is the scroller's.
    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        let track = rect(for: .knobSlot)
        let scale = window?.backingScaleFactor ?? 2
        if !rect(for: .knob).contains(point),
            let row = ScrollbarMath.markRow(
                near: Double((point.y - track.minY) * scale), rows: marks, total: markTotal,
                height: Int(track.height * scale), reach: Double(4 * scale))
        {
            terminal?.scroll(toRow: ScrollbarMath.offset(centring: UInt64(row), in: position))
            return
        }
        dragging = true
        // Returns once the button is up.
        super.mouseDown(with: event)
        dragging = false
        fadeLater()
    }

    @objc private func scrolled(_ sender: Any?) {
        switch hitPart {
        case .knob, .knobSlot:
            terminal?.scroll(toRow: ScrollbarMath.row(atValue: doubleValue, in: position))
        case .decrementPage:
            terminal?.scrollHistory("scroll-page-up")
        case .incrementPage:
            terminal?.scrollHistory("scroll-page-down")
        default:
            break
        }
    }

    /// AppKit's layer drawing would skip `draw(_:)`, and leave an overlay scroller, which no
    /// scroll view animates here, invisible.
    override var wantsUpdateLayer: Bool { false }

    override func draw(_ dirtyRect: NSRect) {
        if scrollerStyle == .legacy || hovered || !marks.isEmpty {
            drawKnobSlot(in: rect(for: .knobSlot), highlight: false)
        }
        drawKnob()
    }

    /// Over the knob, so the matches on screen (the selected one among them) stay marked. The
    /// strip shares the scroller's height, so both place a row alike.
    private func drawMarks(width: CGFloat, inset: CGFloat, selectedInset: CGFloat) {
        guard !marks.isEmpty, markTotal > 0 else { return }
        let track = rect(for: .knobSlot)
        let scale = window?.backingScaleFactor ?? 2
        let height = Int(track.height * scale)
        if markPixels?.height != height {
            markPixels = (
                height, ScrollbarMath.markPixels(rows: marks, total: markTotal, height: height))
        }
        func fill(_ pixel: Int, inset: CGFloat, thickness: CGFloat) {
            let y = track.minY + CGFloat(pixel) / scale - thickness / 2
            NSRect(x: inset, y: y, width: width - 2 * inset, height: thickness).fill()
        }
        // System colours: they follow the appearance, which follows the theme (see PaneView).
        NSColor.systemOrange.setFill()
        for pixel in markPixels?.rows ?? [] {
            fill(pixel, inset: inset, thickness: 2)
        }
        if let selectedMark,
            let pixel = ScrollbarMath.markPixels(
                rows: [selectedMark], total: markTotal, height: height
            ).first
        {
            NSColor.systemRed.setFill()
            fill(pixel, inset: selectedInset, thickness: 4)
        }
    }
}

/// The layer of marks over the scroller: draws in its coordinates and lets every click through.
private final class MarkView: NSView {
    var draw: (() -> Void)?
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) { draw?() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}
