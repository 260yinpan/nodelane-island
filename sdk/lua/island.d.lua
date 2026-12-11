---@meta _
---@version JIT

---@alias IslandColor string # #RRGGBB or #RRGGBBAA
---@alias IslandPresentation "compact"|"minimal"|"expanded"
---@alias AlertEndReason "timeout"|"user"|"preempted"|"suppressed"|"expired"
---@alias IslandHandle lightuserdata|ffi.cdata*|integer
---@alias IslandTextStyle "label"|"metric"|"title"|"subtitle"|"kpi"|"caption"
---@alias IslandTransition "numeric"|"blur"|"fade"
---A semantic symbol or a single UTF-8 glyph from Segoe Fluent Icons.
---@alias IslandSymbolName string
---| "Timer"
---| "Clock"
---| "Play"
---| "Pause"
---| "Stop"
---| "Previous"
---| "Next"
---| "Music"
---| "Volume"
---| "Mute"
---| "Battery"
---| "BatteryCharging"
---| "Bolt"
---| "BatteryLow"
---| "Bluetooth"
---| "Headphones"
---| "Mic"
---| "Video"
---| "Download"
---| "Check"
---| "Warning"
---| "Dismiss"
---| "Phone"
---| "PhoneHangUp"
---| "Calendar"
---| "Bell"
---| "Wifi"
---| "Refresh"
---| "Info"

---@class IslandView

---@class IslandViews
---@field compact? { leading?: IslandView, trailing?: IslandView }
---@field minimal? IslandView
---@field expanded? { size?: "s"|"m"|"l", leading?: IslandView, trailing?: IslandView, center?: IslandView, bottom?: IslandView }

---@class IslandViewOptions
---@field key? string
---@field padding? number|{ x?: number, y?: number, [1]?: number, [2]?: number, left?: number, top?: number, right?: number, bottom?: number }
---@field frame? { w?: number, h?: number }
---@field opacity? number

---@class IslandStack: IslandViewOptions
---@field spacing? number
---@field align? "start"|"center"|"end"
---@field [integer] IslandView

---@class IslandTextOptions: IslandViewOptions
---@field style? IslandTextStyle
---@field transition? IslandTransition
---@field color? IslandColor
---@field lines? integer

---@alias IslandImageSource string|{ bytes: string }|{ hicon: IslandHandle }

---@class IslandImageOptions: IslandViewOptions
---@field size? number|{ w: number, h: number }
---@field corner? number

---@class IslandColorOptions: IslandViewOptions
---@field color? IslandColor

---@class IslandSymbolOptions: IslandColorOptions
---@field size? number

---@class IslandButtonOptions: IslandViewOptions
---@field accent? IslandColor

---@alias IslandPoint { x: number, y: number }|{ [1]: number, [2]: number }
---@alias IslandStroke { color?: IslandColor, width?: number }

---Commands record geometry in local DIP during view evaluation.
---@class IslandGraphics
---@field line fun(self: IslandGraphics, x1: number, y1: number, x2: number, y2: number, opts?: IslandStroke)
---@field rect fun(self: IslandGraphics, x: number, y: number, w: number, h: number, opts?: { color?: IslandColor, corner?: number })
---@field path fun(self: IslandGraphics, points: IslandPoint[], opts?: { color?: IslandColor, width?: number, closed?: boolean })
---@field fill fun(self: IslandGraphics, points: IslandPoint[], opts?: { color?: IslandColor })

---@class IslandUI
---@field hstack fun(children: IslandStack): IslandView
---@field vstack fun(children: IslandStack): IslandView
---@field zstack fun(children: IslandStack): IslandView
---@field spacer fun(min?: number, opts?: IslandViewOptions): IslandView
---@field text fun(str: string, opts?: IslandTextOptions): IslandView
---@field image fun(src: IslandImageSource, opts?: IslandImageOptions): IslandView
---@field symbol fun(name: IslandSymbolName, opts?: IslandSymbolOptions): IslandView
---@field progress fun(v: number, opts?: IslandColorOptions): IslandView
---@field ring fun(v: number, opts?: IslandColorOptions): IslandView
---@field canvas fun(w: number, h: number, draw: fun(g: IslandGraphics), opts?: IslandViewOptions): IslandView
---@field button fun(child: IslandView, on_click: fun(), opts?: IslandButtonOptions): IslandView

---@class IslandActivitySpec
---@field id? string # Defaults to "main".
---@field channel? string # Defaults to "default".
---@field priority? integer # 0–100.
---@field accent? IslandColor
---@field state? table
---@field view? fun(state: table): IslandViews

---@class IslandActivity
---@field state table # Read-only. Use set to shallow-merge a patch and reevaluate the View.
---@field set fun(self: IslandActivity, patch: table)
---@field finish fun(self: IslandActivity)

---@class IslandAlertSpec
---@field id? string # Equal ids update the same Alert.
---@field channel? string # Defaults to "alert".
---@field duration? number # Seconds.
---@field ttl? number # Maximum queued time in seconds.
---@field accent? IslandColor
---@field view? IslandViews|fun(): IslandViews
---@field on_end? fun(reason: AlertEndReason) # Dismiss and unload do not invoke this callback.

---@class IslandAlert
---@field update fun(self: IslandAlert, spec: IslandAlertSpec)
---@field dismiss fun(self: IslandAlert)

---@class IslandSubscription
---@field cancel fun(self: IslandSubscription)

---@class IslandLog
---@field debug fun(...: any)
---@field info fun(...: any)
---@field warn fun(...: any)
---@field error fun(...: any)

---@class Island
---@field ui IslandUI
---@field log IslandLog
---@field settings table<string, any> # Merged Header defaults and user overrides.
island = {}

---@param spec IslandActivitySpec
---@return IslandActivity
function island.activity(spec) end

---@param spec IslandAlertSpec
---@return IslandAlert
function island.alert(spec) end

---@param ms number
---@param fn fun()
---@return IslandSubscription
function island.after(ms, fn) end

---@param ms number
---@param fn fun()
---@return IslandSubscription
function island.every(ms, fn) end

---@param handle IslandHandle # Waitable Win32 handle.
---@param fn fun()
---@return IslandSubscription
function island.wait(handle, fn) end

---@overload fun(event: "settings", fn: fun(settings: table)): IslandSubscription
---@overload fun(event: "unload", fn: fun()): IslandSubscription
---@overload fun(event: "presentation", fn: fun(id: string, p: IslandPresentation?)): IslandSubscription
---@param event string
---@param fn fun(payload: string?) # post(NULL, 0) delivers nil. A non-null empty payload delivers "".
---@return IslandSubscription
function island.on(event, fn) end

---@param path string
---@return string # Absolute DLL path in this generation's shadow directory.
function island.native(path) end

---@return lightuserdata # const IslandApi* from island.h.
function island.native_api() end

---@return integer # Generation-tagged IslandPlugin, exactly representable as a Lua number.
function island.native_handle() end

---@class IslandUtf8
---@field charpattern string
---@field char fun(...: integer): string
---@field codes fun(s: string): (fun(s: string, previous: integer): integer, integer), string, integer
---@field len fun(s: string, i?: integer, j?: integer): integer?, integer? # On error the second result is the one-based byte index.
---@field offset fun(s: string, n: integer, i?: integer): integer?
local utf8 = {}

---@param s string
---@param i? integer
---@param j? integer
---@return integer ... # One result for each character starting in the selected byte range.
function utf8.codepoint(s, i, j) end

---@class IslandHttpOptions
---@field headers? table<string, string>
---@field timeout_ms? integer # Deadline for the whole request in positive milliseconds, default 10000.

---@class IslandHttpRequest: IslandHttpOptions
---@field url string
---@field method? string # Defaults to GET.
---@field body? string # Bytes.

---@class IslandHttpResponse
---@field status integer
---@field body string # Bytes.
---@field headers table<string, string> # Lowercase names. The last value wins for repeated names.

---@class IslandHttp
---@field request fun(opts: IslandHttpRequest): IslandHttpResponse?, string?
---@field get fun(url: string, opts?: IslandHttpOptions): IslandHttpResponse?, string?
local http = {}

---@overload fun(url: string, opts: IslandHttpOptions): IslandHttpResponse?, string?
---@param url string
---@param body? string
---@param opts? IslandHttpOptions
---@return IslandHttpResponse? response
---@return string? error
function http.post(url, body, opts) end

---@alias IslandCommand string|string[] # Command line, or executable followed by literal arguments.

---@class IslandSpawnOptions
---@field cwd? string
---@field env? table<string, string> # Overrides the inherited environment, case-insensitively.
---@field stdin? string # Bytes.

---@class IslandRunOptions: IslandSpawnOptions
---@field timeout_ms? integer # Positive milliseconds, default 10000.

---@class IslandProcessResult
---@field ok boolean # code == 0
---@field code integer
---@field stdout string # Bytes.
---@field stderr string # Bytes.

---@class IslandProcess
---@field run fun(cmd: IslandCommand, opts?: IslandRunOptions): IslandProcessResult?, string?
---@field spawn fun(cmd: IslandCommand, opts?: IslandSpawnOptions): { pid: integer }?, string?

---@alias IslandMediaStatus "closed"|"opened"|"changing"|"stopped"|"playing"|"paused"

---@class IslandMediaState
---@field app_id string
---@field title string
---@field artist string
---@field album string
---@field status IslandMediaStatus
---@field playing boolean
---@field cover? string # Encoded image bytes for ui.image { bytes = ... }.
---@field position number # Elapsed playback position in nonnegative seconds.
---@field duration number # Track duration in nonnegative seconds, 0 when unknown.
---@field can_play boolean
---@field can_pause boolean
---@field can_toggle boolean
---@field can_next boolean
---@field can_previous boolean
---@field can_seek boolean

---@class IslandMedia
---@field current fun(): IslandMediaState?, string? # Nil without an error when no session is active.
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.media") when state changes.
---@field play fun(): boolean, string?
---@field pause fun(): boolean, string?
---@field toggle fun(): boolean, string?
---@field next fun(): boolean, string?
---@field previous fun(): boolean, string?
---@field seek fun(seconds: number): boolean, string?

---@alias IslandBatteryStatus "not_present"|"discharging"|"idle"|"charging"

---@class IslandPowerStatus
---@field has_battery boolean
---@field status IslandBatteryStatus
---@field plugged boolean
---@field charging boolean
---@field percent? integer # 0–100 when a battery is present and reported.
---@field saver boolean
---@field remaining_seconds? integer # Estimated remaining discharge time in positive seconds.

---@class IslandPower
---@field status fun(): IslandPowerStatus?, string?
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.power") when power state changes.

---@alias IslandDeviceKind "headphones"|"speaker"|"microphone"|"phone"|"camera"|"bluetooth"

---@class IslandDevice
---@field id string
---@field name string
---@field kind IslandDeviceKind
---@field connected boolean
---@field bluetooth boolean
---@field battery? integer # 0–100 when reported by the device.

---@class IslandDeviceEvent: IslandDevice
---@field action "connected"|"disconnected"

---@class IslandDevices
---@field list fun(): IslandDevice[]?, string?
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.devices") when events are queued.
---@field poll fun(): IslandDeviceEvent[]
