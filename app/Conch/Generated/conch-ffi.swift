public func conchVersion() -> RustString {
    RustString(ptr: __swift_bridge__$conch_version())
}
public func libghosttyVtVersion() -> RustString {
    RustString(ptr: __swift_bridge__$libghostty_vt_version())
}
public func configLoadAtLaunch() -> ConfigReport {
    ConfigReport(ptr: __swift_bridge__$config_load_at_launch())
}
public func configReload() -> ConfigReport {
    ConfigReport(ptr: __swift_bridge__$config_reload())
}
public func configPath() -> RustString {
    RustString(ptr: __swift_bridge__$config_path())
}
public func configCopyOnSelect() -> Bool {
    __swift_bridge__$config_copy_on_select()
}
public func configConfirmPaste() -> Bool {
    __swift_bridge__$config_confirm_paste()
}
public func configCreateIfMissing() -> Bool {
    __swift_bridge__$config_create_if_missing()
}
public func configSetDarkAppearance(_ dark: Bool) {
    __swift_bridge__$config_set_dark_appearance(dark)
}
public func configWindowSize<GenericToRustStr: ToRustStr>(_ scale: Double, _ profile: GenericToRustStr) -> WindowSize {
    return profile.toRustStr({ profileAsRustStr in
        __swift_bridge__$config_window_size(scale, profileAsRustStr).intoSwiftRepr()
    })
}
public func configUnfocusedSplitOpacity() -> Double {
    __swift_bridge__$config_unfocused_split_opacity()
}
public func configBackgroundRgb<GenericToRustStr: ToRustStr>(_ profile: GenericToRustStr) -> UInt32 {
    return profile.toRustStr({ profileAsRustStr in
        __swift_bridge__$config_background_rgb(profileAsRustStr)
    })
}
public func configProfileNames() -> RustString {
    RustString(ptr: __swift_bridge__$config_profile_names())
}
public func configDefaultProfile() -> RustString {
    RustString(ptr: __swift_bridge__$config_default_profile())
}
public func configProfileProgram<GenericToRustStr: ToRustStr>(_ profile: GenericToRustStr) -> RustString {
    return profile.toRustStr({ profileAsRustStr in
        RustString(ptr: __swift_bridge__$config_profile_program(profileAsRustStr))
    })
}
public func configRestoreWindows() -> Bool {
    __swift_bridge__$config_restore_windows()
}
public func configNotifyAfter() -> Double {
    __swift_bridge__$config_notify_after()
}
public func configProgramNotifications() -> Bool {
    __swift_bridge__$config_program_notifications()
}
public func configShowScrollbar() -> Bool {
    __swift_bridge__$config_show_scrollbar()
}
public func configKeyBindings<GenericToRustStr: ToRustStr>(_ profile: GenericToRustStr) -> RustVec<KeyEntry> {
    return profile.toRustStr({ profileAsRustStr in
        RustVec(ptr: __swift_bridge__$config_key_bindings(profileAsRustStr))
    })
}
public struct CursorRect {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double,y: Double,width: Double,height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    @inline(__always)
    func intoFfiRepr() -> __swift_bridge__$CursorRect {
        { let val = self; return __swift_bridge__$CursorRect(x: val.x, y: val.y, width: val.width, height: val.height); }()
    }
}
extension __swift_bridge__$CursorRect {
    @inline(__always)
    func intoSwiftRepr() -> CursorRect {
        { let val = self; return CursorRect(x: val.x, y: val.y, width: val.width, height: val.height); }()
    }
}
extension __swift_bridge__$Option$CursorRect {
    @inline(__always)
    func intoSwiftRepr() -> Optional<CursorRect> {
        if self.is_some {
            return self.val.intoSwiftRepr()
        } else {
            return nil
        }
    }

    @inline(__always)
    static func fromSwiftRepr(_ val: Optional<CursorRect>) -> __swift_bridge__$Option$CursorRect {
        if let v = val {
            return __swift_bridge__$Option$CursorRect(is_some: true, val: v.intoFfiRepr())
        } else {
            return __swift_bridge__$Option$CursorRect(is_some: false, val: __swift_bridge__$CursorRect())
        }
    }
}
public struct WindowSize {
    public var width: Double
    public var height: Double

    public init(width: Double,height: Double) {
        self.width = width
        self.height = height
    }

    @inline(__always)
    func intoFfiRepr() -> __swift_bridge__$WindowSize {
        { let val = self; return __swift_bridge__$WindowSize(width: val.width, height: val.height); }()
    }
}
extension __swift_bridge__$WindowSize {
    @inline(__always)
    func intoSwiftRepr() -> WindowSize {
        { let val = self; return WindowSize(width: val.width, height: val.height); }()
    }
}
extension __swift_bridge__$Option$WindowSize {
    @inline(__always)
    func intoSwiftRepr() -> Optional<WindowSize> {
        if self.is_some {
            return self.val.intoSwiftRepr()
        } else {
            return nil
        }
    }

    @inline(__always)
    static func fromSwiftRepr(_ val: Optional<WindowSize>) -> __swift_bridge__$Option$WindowSize {
        if let v = val {
            return __swift_bridge__$Option$WindowSize(is_some: true, val: v.intoFfiRepr())
        } else {
            return __swift_bridge__$Option$WindowSize(is_some: false, val: __swift_bridge__$WindowSize())
        }
    }
}

public class ConfigReport: ConfigReportRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$ConfigReport$_free(ptr)
        }
    }
}
public class ConfigReportRefMut: ConfigReportRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class ConfigReportRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension ConfigReportRef {
    public func path() -> RustString {
        RustString(ptr: __swift_bridge__$ConfigReport$path(ptr))
    }

    public func messages() -> RustString {
        RustString(ptr: __swift_bridge__$ConfigReport$messages(ptr))
    }

    public func hasErrors() -> Bool {
        __swift_bridge__$ConfigReport$has_errors(ptr)
    }

    public func applied() -> Bool {
        __swift_bridge__$ConfigReport$applied(ptr)
    }
}
extension ConfigReport: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_ConfigReport$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_ConfigReport$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: ConfigReport) {
        __swift_bridge__$Vec_ConfigReport$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_ConfigReport$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (ConfigReport(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ConfigReportRef> {
        let pointer = __swift_bridge__$Vec_ConfigReport$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ConfigReportRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ConfigReportRefMut> {
        let pointer = __swift_bridge__$Vec_ConfigReport$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ConfigReportRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<ConfigReportRef> {
        UnsafePointer<ConfigReportRef>(OpaquePointer(__swift_bridge__$Vec_ConfigReport$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_ConfigReport$len(vecPtr)
    }
}


public class KeyEntry: KeyEntryRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$KeyEntry$_free(ptr)
        }
    }
}
public class KeyEntryRefMut: KeyEntryRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class KeyEntryRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension KeyEntryRef {
    public func modifiers() -> UInt8 {
        __swift_bridge__$KeyEntry$modifiers(ptr)
    }

    public func keyCode() -> UInt16 {
        __swift_bridge__$KeyEntry$key_code(ptr)
    }

    public func character() -> RustString {
        RustString(ptr: __swift_bridge__$KeyEntry$character(ptr))
    }

    public func action() -> RustString {
        RustString(ptr: __swift_bridge__$KeyEntry$action(ptr))
    }

    public func text() -> RustString {
        RustString(ptr: __swift_bridge__$KeyEntry$text(ptr))
    }
}
extension KeyEntry: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_KeyEntry$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_KeyEntry$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: KeyEntry) {
        __swift_bridge__$Vec_KeyEntry$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_KeyEntry$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (KeyEntry(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<KeyEntryRef> {
        let pointer = __swift_bridge__$Vec_KeyEntry$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return KeyEntryRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<KeyEntryRefMut> {
        let pointer = __swift_bridge__$Vec_KeyEntry$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return KeyEntryRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<KeyEntryRef> {
        UnsafePointer<KeyEntryRef>(OpaquePointer(__swift_bridge__$Vec_KeyEntry$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_KeyEntry$len(vecPtr)
    }
}


public class FinishedNotice: FinishedNoticeRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$FinishedNotice$_free(ptr)
        }
    }
}
public class FinishedNoticeRefMut: FinishedNoticeRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class FinishedNoticeRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension FinishedNoticeRef {
    public func command() -> RustString {
        RustString(ptr: __swift_bridge__$FinishedNotice$command(ptr))
    }

    public func exitCode() -> Optional<Int32> {
        __swift_bridge__$FinishedNotice$exit_code(ptr).intoSwiftRepr()
    }

    public func seconds() -> Double {
        __swift_bridge__$FinishedNotice$seconds(ptr)
    }

    public func durationText() -> RustString {
        RustString(ptr: __swift_bridge__$FinishedNotice$duration_text(ptr))
    }
}
extension FinishedNotice: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_FinishedNotice$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_FinishedNotice$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: FinishedNotice) {
        __swift_bridge__$Vec_FinishedNotice$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_FinishedNotice$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (FinishedNotice(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<FinishedNoticeRef> {
        let pointer = __swift_bridge__$Vec_FinishedNotice$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return FinishedNoticeRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<FinishedNoticeRefMut> {
        let pointer = __swift_bridge__$Vec_FinishedNotice$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return FinishedNoticeRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<FinishedNoticeRef> {
        UnsafePointer<FinishedNoticeRef>(OpaquePointer(__swift_bridge__$Vec_FinishedNotice$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_FinishedNotice$len(vecPtr)
    }
}


public class ProgramNotification: ProgramNotificationRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$ProgramNotification$_free(ptr)
        }
    }
}
public class ProgramNotificationRefMut: ProgramNotificationRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class ProgramNotificationRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension ProgramNotificationRef {
    public func title() -> RustString {
        RustString(ptr: __swift_bridge__$ProgramNotification$title(ptr))
    }

    public func body() -> RustString {
        RustString(ptr: __swift_bridge__$ProgramNotification$body(ptr))
    }
}
extension ProgramNotification: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_ProgramNotification$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_ProgramNotification$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: ProgramNotification) {
        __swift_bridge__$Vec_ProgramNotification$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_ProgramNotification$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (ProgramNotification(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ProgramNotificationRef> {
        let pointer = __swift_bridge__$Vec_ProgramNotification$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ProgramNotificationRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ProgramNotificationRefMut> {
        let pointer = __swift_bridge__$Vec_ProgramNotification$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ProgramNotificationRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<ProgramNotificationRef> {
        UnsafePointer<ProgramNotificationRef>(OpaquePointer(__swift_bridge__$Vec_ProgramNotification$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_ProgramNotification$len(vecPtr)
    }
}


public class ClipboardPrompt: ClipboardPromptRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$ClipboardPrompt$_free(ptr)
        }
    }
}
public class ClipboardPromptRefMut: ClipboardPromptRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class ClipboardPromptRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension ClipboardPromptRef {
    public func id() -> UInt64 {
        __swift_bridge__$ClipboardPrompt$id(ptr)
    }

    public func program() -> RustString {
        RustString(ptr: __swift_bridge__$ClipboardPrompt$program(ptr))
    }

    public func canRemember() -> Bool {
        __swift_bridge__$ClipboardPrompt$can_remember(ptr)
    }

    public func ask() -> Bool {
        __swift_bridge__$ClipboardPrompt$ask(ptr)
    }
}
extension ClipboardPrompt: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_ClipboardPrompt$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_ClipboardPrompt$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: ClipboardPrompt) {
        __swift_bridge__$Vec_ClipboardPrompt$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_ClipboardPrompt$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (ClipboardPrompt(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ClipboardPromptRef> {
        let pointer = __swift_bridge__$Vec_ClipboardPrompt$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ClipboardPromptRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<ClipboardPromptRefMut> {
        let pointer = __swift_bridge__$Vec_ClipboardPrompt$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return ClipboardPromptRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<ClipboardPromptRef> {
        UnsafePointer<ClipboardPromptRef>(OpaquePointer(__swift_bridge__$Vec_ClipboardPrompt$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_ClipboardPrompt$len(vecPtr)
    }
}


public class LinkTarget: LinkTargetRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$LinkTarget$_free(ptr)
        }
    }
}
public class LinkTargetRefMut: LinkTargetRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class LinkTargetRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension LinkTargetRef {
    public func url() -> RustString {
        RustString(ptr: __swift_bridge__$LinkTarget$url(ptr))
    }

    public func shown() -> Optional<RustString> {
        { let val = __swift_bridge__$LinkTarget$shown(ptr); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }
}
extension LinkTarget: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_LinkTarget$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_LinkTarget$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: LinkTarget) {
        __swift_bridge__$Vec_LinkTarget$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_LinkTarget$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (LinkTarget(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<LinkTargetRef> {
        let pointer = __swift_bridge__$Vec_LinkTarget$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return LinkTargetRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<LinkTargetRefMut> {
        let pointer = __swift_bridge__$Vec_LinkTarget$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return LinkTargetRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<LinkTargetRef> {
        UnsafePointer<LinkTargetRef>(OpaquePointer(__swift_bridge__$Vec_LinkTarget$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_LinkTarget$len(vecPtr)
    }
}

public struct ScrollPosition {
    public var total: UInt64
    public var offset: UInt64
    public var len: UInt64

    public init(total: UInt64,offset: UInt64,len: UInt64) {
        self.total = total
        self.offset = offset
        self.len = len
    }

    @inline(__always)
    func intoFfiRepr() -> __swift_bridge__$ScrollPosition {
        { let val = self; return __swift_bridge__$ScrollPosition(total: val.total, offset: val.offset, len: val.len); }()
    }
}
extension __swift_bridge__$ScrollPosition {
    @inline(__always)
    func intoSwiftRepr() -> ScrollPosition {
        { let val = self; return ScrollPosition(total: val.total, offset: val.offset, len: val.len); }()
    }
}
extension __swift_bridge__$Option$ScrollPosition {
    @inline(__always)
    func intoSwiftRepr() -> Optional<ScrollPosition> {
        if self.is_some {
            return self.val.intoSwiftRepr()
        } else {
            return nil
        }
    }

    @inline(__always)
    static func fromSwiftRepr(_ val: Optional<ScrollPosition>) -> __swift_bridge__$Option$ScrollPosition {
        if let v = val {
            return __swift_bridge__$Option$ScrollPosition(is_some: true, val: v.intoFfiRepr())
        } else {
            return __swift_bridge__$Option$ScrollPosition(is_some: false, val: __swift_bridge__$ScrollPosition())
        }
    }
}

public class MarkList: MarkListRefMut {
    var isOwned: Bool = true

    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }

    deinit {
        if isOwned {
            __swift_bridge__$MarkList$_free(ptr)
        }
    }
}
public class MarkListRefMut: MarkListRef {
    public override init(ptr: UnsafeMutableRawPointer) {
        super.init(ptr: ptr)
    }
}
public class MarkListRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension MarkListRef {
    public func generation() -> UInt64 {
        __swift_bridge__$MarkList$generation(ptr)
    }

    public func total() -> UInt64 {
        __swift_bridge__$MarkList$total(ptr)
    }

    public func selected() -> Int64 {
        __swift_bridge__$MarkList$selected(ptr)
    }

    public func rows() -> RustVec<UInt32> {
        RustVec(ptr: __swift_bridge__$MarkList$rows(ptr))
    }
}
extension MarkList: Vectorizable {
    public static func vecOfSelfNew() -> UnsafeMutableRawPointer {
        __swift_bridge__$Vec_MarkList$new()
    }

    public static func vecOfSelfFree(vecPtr: UnsafeMutableRawPointer) {
        __swift_bridge__$Vec_MarkList$drop(vecPtr)
    }

    public static func vecOfSelfPush(vecPtr: UnsafeMutableRawPointer, value: MarkList) {
        __swift_bridge__$Vec_MarkList$push(vecPtr, {value.isOwned = false; return value.ptr;}())
    }

    public static func vecOfSelfPop(vecPtr: UnsafeMutableRawPointer) -> Optional<Self> {
        let pointer = __swift_bridge__$Vec_MarkList$pop(vecPtr)
        if pointer == nil {
            return nil
        } else {
            return (MarkList(ptr: pointer!) as! Self)
        }
    }

    public static func vecOfSelfGet(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<MarkListRef> {
        let pointer = __swift_bridge__$Vec_MarkList$get(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return MarkListRef(ptr: pointer!)
        }
    }

    public static func vecOfSelfGetMut(vecPtr: UnsafeMutableRawPointer, index: UInt) -> Optional<MarkListRefMut> {
        let pointer = __swift_bridge__$Vec_MarkList$get_mut(vecPtr, index)
        if pointer == nil {
            return nil
        } else {
            return MarkListRefMut(ptr: pointer!)
        }
    }

    public static func vecOfSelfAsPtr(vecPtr: UnsafeMutableRawPointer) -> UnsafePointer<MarkListRef> {
        UnsafePointer<MarkListRef>(OpaquePointer(__swift_bridge__$Vec_MarkList$as_ptr(vecPtr)))
    }

    public static func vecOfSelfLen(vecPtr: UnsafeMutableRawPointer) -> UInt {
        __swift_bridge__$Vec_MarkList$len(vecPtr)
    }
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
    public convenience init<GenericIntoRustString: IntoRustString>(_ layer_ptr: UInt, _ width_px: UInt32, _ height_px: UInt32, _ scale: Double, _ profile: GenericIntoRustString, _ folder: GenericIntoRustString) {
        self.init(ptr: __swift_bridge__$TerminalSurface$new(layer_ptr, width_px, height_px, scale, { let rustString = profile.intoRustString(); rustString.isOwned = false; return rustString.ptr }(), { let rustString = folder.intoRustString(); rustString.isOwned = false; return rustString.ptr }()))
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

    public func applyConfig() {
        __swift_bridge__$TerminalSurface$apply_config(ptr)
    }

    public func takeFinishedCommand() -> Optional<FinishedNotice> {
        { let val = __swift_bridge__$TerminalSurface$take_finished_command(ptr); if val != nil { return FinishedNotice(ptr: val!) } else { return nil } }()
    }

    public func takeNotification() -> Optional<ProgramNotification> {
        { let val = __swift_bridge__$TerminalSurface$take_notification(ptr); if val != nil { return ProgramNotification(ptr: val!) } else { return nil } }()
    }

    public func adjustFontSize(_ steps: Int32) {
        __swift_bridge__$TerminalSurface$adjust_font_size(ptr, steps)
    }

    public func resetFontSize() {
        __swift_bridge__$TerminalSurface$reset_font_size(ptr)
    }

    public func scroll(_ delta_y: Double, _ precise: Bool, _ momentum: Bool, _ began: Bool, _ modifier_flags: UInt64, _ x_px: Double, _ y_px: Double) {
        __swift_bridge__$TerminalSurface$scroll(ptr, delta_y, precise, momentum, began, modifier_flags, x_px, y_px)
    }

    public func scrollSideways(_ delta_x: Double, _ precise: Bool, _ momentum: Bool, _ began: Bool, _ modifier_flags: UInt64, _ x_px: Double, _ y_px: Double) {
        __swift_bridge__$TerminalSurface$scroll_sideways(ptr, delta_x, precise, momentum, began, modifier_flags, x_px, y_px)
    }
}
public class TerminalSurfaceRef {
    var ptr: UnsafeMutableRawPointer

    public init(ptr: UnsafeMutableRawPointer) {
        self.ptr = ptr
    }
}
extension TerminalSurfaceRef {
    public func startNotice() -> RustString {
        RustString(ptr: __swift_bridge__$TerminalSurface$start_notice(ptr))
    }

    public func workingDirectory() -> RustString {
        RustString(ptr: __swift_bridge__$TerminalSurface$working_directory(ptr))
    }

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

    public func title() -> RustString {
        RustString(ptr: __swift_bridge__$TerminalSurface$title(ptr))
    }

    public func find<GenericIntoRustString: IntoRustString>(_ text: GenericIntoRustString, _ regex: Bool) {
        __swift_bridge__$TerminalSurface$find(ptr, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }(), regex)
    }

    public func findNext() {
        __swift_bridge__$TerminalSurface$find_next(ptr)
    }

    public func findPrevious() {
        __swift_bridge__$TerminalSurface$find_previous(ptr)
    }

    public func endFind() {
        __swift_bridge__$TerminalSurface$end_find(ptr)
    }

    public func searchTotal() -> UInt64 {
        __swift_bridge__$TerminalSurface$search_total(ptr)
    }

    public func searchSelected() -> Int64 {
        __swift_bridge__$TerminalSurface$search_selected(ptr)
    }

    public func isSearching() -> Bool {
        __swift_bridge__$TerminalSurface$is_searching(ptr)
    }

    public func isSearchInvalid() -> Bool {
        __swift_bridge__$TerminalSurface$is_search_invalid(ptr)
    }

    public func isSearchTooLarge() -> Bool {
        __swift_bridge__$TerminalSurface$is_search_too_large(ptr)
    }

    public func searchMarks(_ seen: UInt64) -> Optional<MarkList> {
        { let val = __swift_bridge__$TerminalSurface$search_marks(ptr, seen); if val != nil { return MarkList(ptr: val!) } else { return nil } }()
    }

    public func scrollPosition() -> ScrollPosition {
        __swift_bridge__$TerminalSurface$scroll_position(ptr).intoSwiftRepr()
    }

    public func scrollToRow(_ row: UInt64) {
        __swift_bridge__$TerminalSurface$scroll_to_row(ptr, row)
    }

    public func foregroundProgram() -> RustString {
        RustString(ptr: __swift_bridge__$TerminalSurface$foreground_program(ptr))
    }

    public func selectionText() -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$selection_text(ptr); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func hasSelection() -> Bool {
        __swift_bridge__$TerminalSurface$has_selection(ptr)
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

    public func keyEvent<GenericIntoRustString: IntoRustString>(_ action: UInt8, _ keycode: UInt16, _ modifier_flags: UInt64, _ text: GenericIntoRustString, _ unshifted: UInt32, _ composing: Bool) {
        __swift_bridge__$TerminalSurface$key_event(ptr, action, keycode, modifier_flags, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }(), unshifted, composing)
    }

    public func insertText<GenericIntoRustString: IntoRustString>(_ text: GenericIntoRustString) {
        __swift_bridge__$TerminalSurface$insert_text(ptr, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }())
    }

    public func sendText<GenericIntoRustString: IntoRustString>(_ text: GenericIntoRustString) {
        __swift_bridge__$TerminalSurface$send_text(ptr, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }())
    }

    public func paste<GenericIntoRustString: IntoRustString>(_ text: GenericIntoRustString, _ allow_unsafe: Bool) -> UInt8 {
        __swift_bridge__$TerminalSurface$paste(ptr, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }(), allow_unsafe)
    }

    public func setPreedit<GenericIntoRustString: IntoRustString>(_ text: GenericIntoRustString) {
        __swift_bridge__$TerminalSurface$set_preedit(ptr, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }())
    }

    public func cursorRect() -> CursorRect {
        __swift_bridge__$TerminalSurface$cursor_rect(ptr).intoSwiftRepr()
    }

    public func mouseEvent(_ action: UInt8, _ button: UInt8, _ modifier_flags: UInt64, _ x_px: Double, _ y_px: Double) {
        __swift_bridge__$TerminalSurface$mouse_event(ptr, action, button, modifier_flags, x_px, y_px)
    }

    public func selectAll() {
        __swift_bridge__$TerminalSurface$select_all(ptr)
    }

    public func jumpToPrompt(_ by: Int32) {
        __swift_bridge__$TerminalSurface$jump_to_prompt(ptr, by)
    }

    public func clearBuffer() {
        __swift_bridge__$TerminalSurface$clear_buffer(ptr)
    }

    public func clearScrollback() {
        __swift_bridge__$TerminalSurface$clear_scrollback(ptr)
    }

    public func scrollLines(_ by: Int32) {
        __swift_bridge__$TerminalSurface$scroll_lines(ptr, by)
    }

    public func scrollPages(_ by: Int32) {
        __swift_bridge__$TerminalSurface$scroll_pages(ptr, by)
    }

    public func scrollToEnd(_ bottom: Bool) {
        __swift_bridge__$TerminalSurface$scroll_to_end(ptr, bottom)
    }

    public func alternateScreen() -> Bool {
        __swift_bridge__$TerminalSurface$alternate_screen(ptr)
    }

    public func hasCommands() -> Bool {
        __swift_bridge__$TerminalSurface$has_commands(ptr)
    }

    public func atPrompt() -> Bool {
        __swift_bridge__$TerminalSurface$at_prompt(ptr)
    }

    public func commandAt(_ x_px: Double, _ y_px: Double) -> UInt64 {
        __swift_bridge__$TerminalSurface$command_at(ptr, x_px, y_px)
    }

    public func selectOutput() {
        __swift_bridge__$TerminalSurface$select_output(ptr)
    }

    public func commandText(_ command: UInt64) -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$command_text(ptr, command); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func outputText(_ command: UInt64) -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$output_text(ptr, command); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func autoscroll(_ x_px: Double, _ y_px: Double, _ modifier_flags: UInt64) {
        __swift_bridge__$TerminalSurface$autoscroll(ptr, x_px, y_px, modifier_flags)
    }

    public func takeClipboardWrite() -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$take_clipboard_write(ptr); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func clipboardRequest() -> Optional<ClipboardPrompt> {
        { let val = __swift_bridge__$TerminalSurface$clipboard_request(ptr); if val != nil { return ClipboardPrompt(ptr: val!) } else { return nil } }()
    }

    public func allowClipboardRead<GenericIntoRustString: IntoRustString>(_ id: UInt64, _ text: GenericIntoRustString, _ remember: Bool) {
        __swift_bridge__$TerminalSurface$allow_clipboard_read(ptr, id, { let rustString = text.intoRustString(); rustString.isOwned = false; return rustString.ptr }(), remember)
    }

    public func denyClipboardRead(_ id: UInt64) {
        __swift_bridge__$TerminalSurface$deny_clipboard_read(ptr, id)
    }

    public func linkAt(_ x_px: Double, _ y_px: Double) -> Optional<LinkTarget> {
        { let val = __swift_bridge__$TerminalSurface$link_at(ptr, x_px, y_px); if val != nil { return LinkTarget(ptr: val!) } else { return nil } }()
    }

    public func hoverLink(_ x_px: Double, _ y_px: Double) -> Optional<RustString> {
        { let val = __swift_bridge__$TerminalSurface$hover_link(ptr, x_px, y_px); if val != nil { return RustString(ptr: val!) } else { return nil } }()
    }

    public func clearLink() {
        __swift_bridge__$TerminalSurface$clear_link(ptr)
    }

    public func mouseTracking() -> Bool {
        __swift_bridge__$TerminalSurface$mouse_tracking(ptr)
    }

    public func kittyKeyboardFlags() -> UInt8 {
        __swift_bridge__$TerminalSurface$kitty_keyboard_flags(ptr)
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



