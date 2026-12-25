public func conchVersion() -> RustString {
    RustString(ptr: __swift_bridge__$conch_version())
}
public func libghosttyVtVersion() -> RustString {
    RustString(ptr: __swift_bridge__$libghostty_vt_version())
}

public class TerminalSurface: TerminalSurfaceRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$TerminalSurface$_free(ptr)
        }
    }
}
extension TerminalSurface {
    public convenience init(_ layer_ptr: UInt, _ width_px: UInt32, _ height_px: UInt32, _ scale: Double) {
        self.init(ptr: __swift_bridge__$TerminalSurface$new(layer_ptr, width_px, height_px, scale))
    }
}
public class TerminalSurfaceRefMut: TerminalSurfaceRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
extension TerminalSurfaceRefMut {
    public func pollExitCode() -> Optional<Int32> {
        __swift_bridge__$TerminalSurface$poll_exit_code(ptr).intoSwiftRepr()
    }
}
public class TerminalSurfaceRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension TerminalSurfaceRef {
    public func startError() -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$start_error(ptr); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func resize(_ width_px: UInt32, _ height_px: UInt32, _ scale: Double) {
        __swift_bridge__$TerminalSurface$resize(ptr, width_px, height_px, scale)
    }

    public func setVisible(_ visible: Bool) {
        __swift_bridge__$TerminalSurface$set_visible(ptr, visible)
    }

    public func setFocused(_ focused: Bool) {
        __swift_bridge__$TerminalSurface$set_focused(ptr, focused)
    }

    public func framesPresented() -> UInt64 {
        __swift_bridge__$TerminalSurface$frames_presented(ptr)
    }

    public func columns() -> UInt16 {
        __swift_bridge__$TerminalSurface$columns(ptr)
    }

    public func rows() -> UInt16 {
        __swift_bridge__$TerminalSurface$rows(ptr)
    }

    public func isRendering() -> Bool {
        __swift_bridge__$TerminalSurface$is_rendering(ptr)
    }
}
extension TerminalSurface: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_TerminalSurface$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_TerminalSurface$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: TerminalSurface) {
        __swift_bridge__$Vec_TerminalSurface$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_TerminalSurface$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (TerminalSurface(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<TerminalSurfaceRef> {
        let pointer = __swift_bridge__$Vec_TerminalSurface$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return TerminalSurfaceRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<TerminalSurfaceRefMut> {
        let pointer = __swift_bridge__$Vec_TerminalSurface$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return TerminalSurfaceRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<TerminalSurfaceRef> {
        UnsafePointer<TerminalSurfaceRef>(OpaquePointer(__swift_bridge__$Vec_TerminalSurface$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_TerminalSurface$len(vecPtr)
    }
}



