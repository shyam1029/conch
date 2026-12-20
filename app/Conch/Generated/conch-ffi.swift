public func conchVersion() -> RustString {
    RustString(ptr: __swift_bridge__$conch_version())
}
public func libghosttyVtVersion() -> RustString {
    RustString(ptr: __swift_bridge__$libghostty_vt_version())
}

public class SpikeSurface: SpikeSurfaceRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$SpikeSurface$_free(ptr)
        }
    }
}
extension SpikeSurface {
    public convenience init(_ layer_ptr: UInt, _ width: UInt32, _ height: UInt32) {
        self.init(ptr: __swift_bridge__$SpikeSurface$new(layer_ptr, width, height))
    }
}
public class SpikeSurfaceRefMut: SpikeSurfaceRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class SpikeSurfaceRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension SpikeSurfaceRef {
    public func frames_drawn() -> UInt64 {
        __swift_bridge__$SpikeSurface$frames_drawn(ptr)
    }

    public func poll_event() -> Optional<RustString> {
        { let val = __swift_bridge__$SpikeSurface$poll_event(ptr); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }
}
extension SpikeSurface: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_SpikeSurface$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_SpikeSurface$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: SpikeSurface) {
        __swift_bridge__$Vec_SpikeSurface$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_SpikeSurface$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (SpikeSurface(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<SpikeSurfaceRef> {
        let pointer = __swift_bridge__$Vec_SpikeSurface$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return SpikeSurfaceRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<SpikeSurfaceRefMut> {
        let pointer = __swift_bridge__$Vec_SpikeSurface$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return SpikeSurfaceRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<SpikeSurfaceRef> {
        UnsafePointer<SpikeSurfaceRef>(OpaquePointer(__swift_bridge__$Vec_SpikeSurface$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_SpikeSurface$len(vecPtr)
    }
}



