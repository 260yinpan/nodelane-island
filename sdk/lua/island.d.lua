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
---@field key? string # Explicit migration identity. Use distinct keys for different targets or actions.
---@field padding? number|{ x?: number, y?: number, [1]?: number, [2]?: number, left?: number, top?: number, right?: number, bottom?: number }
---@field frame? { w?: number|"fill", h?: number } # "fill" shares the remaining width.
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
---@field size? number # Positive glyph size in DIP.
---@field badge? IslandColor # Cover-sized background; glyph size follows the presentation unless supplied.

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

---@class IslandAlertPatch
---@field channel? string # Defaults to "alert".
---@field duration? number # Seconds for banner or prominent; peek has a fixed duration.
---@field ttl? number # Banner queue deadline in seconds from the first enqueue.
---@field accent? IslandColor
---@field view? IslandViews|fun(): IslandViews # Replaces the complete view; supply both compact and expanded.
---@field on_end? fun(reason: AlertEndReason) # Dismiss and unload do not invoke this callback.

---@class IslandAlertSpec: IslandAlertPatch
---@field id? string # Equal ids update the same Alert.
---@field view IslandViews|fun(): IslandViews # Supply both compact and expanded content.

---@class IslandAlert
---@field update fun(self: IslandAlert, spec: IslandAlertPatch)
---@field dismiss fun(self: IslandAlert)

---@class IslandSubscription
---@field cancel fun(self: IslandSubscription)

---@class IslandLog
---@field debug fun(...: any)
---@field info fun(...: any)
---@field warn fun(...: any)
---@field error fun(...: any)

---Header TOML: each [key] in ==Settings== has type, default and label, plus
---optional description and group. The plugin receives only the resulting values.
---toggle: boolean. number/slider: min, max, step, unit, lte/gte (other key);
---slider requires both bounds. select: options={value,label}[], optional style.
---color: #RRGGBB, optional presets. text: placeholder, max_length, pattern.
---tags: item_type=int|float|string, unit, unique, min, max, max_items.
---secret_ref: slot name or "" to use the setting key. custom: any TOML value.
---Optional @icon accepts an IslandSymbolName or a relative asset path.
---Each ==Channels== entry can set a display label and description.
---@alias IslandSettingType "toggle"|"number"|"slider"|"select"|"color"|"text"|"tags"|"secret_ref"|"custom"

---Slots belong to this source and plugin ID. Moving a user entry file changes its source.
---Access ends when this generation is retired, before unload callbacks run.
---Credential store errors raise Lua errors. Host diagnostics use a fixed summary.
---@class IslandSecrets
---@field get fun(slot: string): string? # Exact bytes, nil if missing.
---@field set fun(slot: string, value: string) # Replace the slot in this plugin's local Windows credential store.
---@field has fun(slot: string): boolean
---@field delete fun(slot: string): boolean # True if the slot existed.
---@field list fun(): string[] # Only this plugin's slot names, sorted.

---@alias IslandPreviewRequest {kind: "activity", channel: string}|{kind: "alert", channel: string, level: "peek"|"banner"|"prominent"}
---@class IslandPreviewResponse
---@field view IslandViews # Alert previews require both compact and expanded content.
---@field accent? IslandColor
---Return nil for an unsupported Channel. A failed callback or invalid View gives a
---generic preview failure without a desktop Alert. Native faults still stop the generation.
---@alias IslandPreviewCallback fun(request: IslandPreviewRequest): IslandPreviewResponse?

---@class IslandPrefsDraft
---@field settings table<string, any> # Nonempty patch of declared Settings. Never pass secret bytes here.
---@field secrets? table<string, string|false> # Slot to bytes; false clears a slot on save.
---@field remove? {title: string, slots: string[]} # Instead of secrets: remove an entity with five seconds to undo.

---@class IslandPrefsConfig
---@field get fun(key: string): any
---@field set fun(key: string, value: any): any # Returns the effective non-sensitive value. Errors on failed validation/write intent.
---@field reset fun(key: string): any # Returns the Header default.
---@field commit fun(draft: IslandPrefsDraft) # Explicit save; on error the draft can be corrected and retried.

---@class IslandPrefsSession
---@field state table
---@field set fun(self: IslandPrefsSession, patch: table) # Shallow merge and publish immediately. A failed view keeps its last successful state, page and callbacks.

---@class IslandPrefsContext
---@field config IslandPrefsConfig
---@field session IslandPrefsSession
---@field settings table<string, any>
---@field secrets IslandSecrets

---@alias IslandPrefsCallback fun(payload: any, session: IslandPrefsSession)
---@alias IslandActionId string|IslandPrefsCallback # Name in the mounted actions table or an inline callback.
---@alias IslandPrefsTone "neutral"|"accent"|"positive"|"warning"|"destructive"
---@class IslandPrefsNode
---@class IslandPrefsAction: IslandPrefsNode
---@class IslandPrefsSubview: IslandPrefsNode
---@class IslandPrefsPage: IslandPrefsNode
---@class IslandPrefsBadge: IslandPrefsNode
---@class IslandPrefsMeter: IslandPrefsNode
---@class IslandPrefsEmpty: IslandPrefsNode
---@class IslandPrefsEntity: IslandPrefsNode

---@class IslandPrefsTab
---@field id string
---@field title string
---@field children IslandPrefsNode[]
---@field actions? IslandPrefsAction[]

---@class IslandPrefsMount
---@field state? table
---@field view fun(state: table, session: IslandPrefsSession): IslandPrefsPage
---@field actions? table<string, IslandPrefsCallback>
---@field close? fun(session: IslandPrefsSession)

---@class IslandPreferences
---@field mount fun(ctx: IslandPrefsContext): IslandPrefsMount
---@field preview? IslandPreviewCallback

---@class IslandPrefsEntityOptions
---@field id string
---@field title string
---@field subtitle? string
---@field icon? IslandSymbolName
---@field badges? IslandPrefsBadge[]
---@field meter? IslandPrefsMeter
---@field status_tone? IslandPrefsTone
---@field enabled? boolean
---@field on_toggle? IslandActionId
---@field on_edit? IslandActionId
---@field on_delete? IslandActionId
---@field quick_actions? IslandPrefsAction[]

---@class IslandPrefsNumber
---@field label? string
---@field value number
---@field min? number
---@field max? number
---@field step? number
---@field unit? string
---@field on_change IslandActionId

---@class IslandPrefs
---@field page fun(spec: {tabs: IslandPrefsTab[], subview?: IslandPrefsSubview}): IslandPrefsPage
---@field section fun(spec: {title: string, description?: string, collapsible?: boolean, actions?: IslandPrefsAction[], children: IslandPrefsNode[]}): IslandPrefsNode
---@field row fun(spec: {title: string, description?: string, icon?: IslandSymbolName, badge?: IslandPrefsBadge, modified?: boolean, on_reset?: IslandActionId, trailing?: IslandPrefsNode}): IslandPrefsNode
---@field subview fun(spec: {title: string, on_close: IslandActionId, children: IslandPrefsNode[], footer_actions?: IslandPrefsAction[]}): IslandPrefsSubview # Draft only; no immediate setting or settings_section nodes, including nested ones. Reuse the on_close name or function for a cancel button.
---@field empty fun(spec: {icon: IslandSymbolName, title: string, description: string, primary_action?: IslandPrefsAction, quick_picks?: IslandPrefsAction[]}): IslandPrefsEmpty
---@field summary_strip fun(spec: {items: {label: string, value: string, sub?: string, tone?: IslandPrefsTone, icon?: IslandSymbolName}[]}): IslandPrefsNode
---@field meter fun(spec: {value: number, max?: number, text?: string, sub?: string, tone?: IslandPrefsTone, markers?: number[]}): IslandPrefsMeter
---@field badge fun(spec: {text: string, tone?: IslandPrefsTone, icon?: IslandSymbolName}): IslandPrefsBadge
---@field callout fun(spec: {title: string, tone?: IslandPrefsTone, message?: string, action?: IslandPrefsAction}): IslandPrefsNode
---@field island_preview fun(spec: IslandPreviewResponse): IslandPrefsNode
---@field collection fun(spec: {items: IslandPrefsEntity[], empty?: IslandPrefsEmpty, reorderable?: boolean, on_reorder?: IslandActionId}): IslandPrefsNode
---@field entity_item fun(spec: IslandPrefsEntityOptions): IslandPrefsEntity
---@field template_picker fun(spec: {items: {id: string, title: string, description?: string, icon?: IslandSymbolName}[], on_select: IslandActionId}): IslandPrefsNode
---@field setting fun(spec: {key: string}): IslandPrefsNode
---@field settings_section fun(spec: {keys?: string[], title?: string}): IslandPrefsNode
---@field action fun(spec: {label: string, icon?: IslandSymbolName, style?: "primary"|"secondary"|"subtle"|"destructive", loading?: boolean, disabled?: boolean, on_click: IslandActionId}): IslandPrefsAction
---@field secret fun(spec: {label: string, has_value: boolean, masked_hint?: string, placeholder?: string, on_change: IslandActionId, on_clear: IslandActionId}): IslandPrefsNode # The host redacts on_change errors, including synchronous view failures.
---@field range_pair fun(spec: {low: number, high: number, min?: number, max?: number, step?: number, unit?: string, on_change: IslandActionId, on_reset?: IslandActionId}): IslandPrefsNode
---@field toggle fun(spec: {value: boolean, label?: string, on_change: IslandActionId}): IslandPrefsNode
---@field slider fun(spec: IslandPrefsNumber): IslandPrefsNode
---@field number fun(spec: IslandPrefsNumber): IslandPrefsNode
---@field select fun(spec: {value: string|integer, options: {value: string|integer, label: string}[], label?: string, on_change: IslandActionId}): IslandPrefsNode
---@field text fun(spec: {value: string, placeholder?: string, validation_error?: string, label?: string, on_change: IslandActionId}): IslandPrefsNode
---@field tags fun(spec: {value: (string|number)[], label?: string, on_change: IslandActionId}): IslandPrefsNode
---@field color fun(spec: {value: string, presets?: string[], label?: string, on_change: IslandActionId}): IslandPrefsNode

---A failed top-level load, require or execution stops this generation. Reload to retry.
---Ordinary callback errors are recoverable. A C++ exception reaching the host as
---LuaJIT's bare runtime error stops the generation, even during a preview.
---@class Island
---@field ui IslandUI
---@field prefs IslandPrefs
---@field secrets IslandSecrets
---@field log IslandLog
---@field settings table<string, any> # Only declared keys, with validated overrides applied to Header defaults.
island = {}

---Registers callbacks on the plugin thread. Mount runs only while its preference page is selected.
---@param spec IslandPreferences
function island.preferences(spec) end

---Returns real Activity/Alert views without publishing them. Return nil for an unsupported Channel.
---@param callback IslandPreviewCallback
function island.preview(callback) end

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
---@field session_id string # Opaque identity for this module's current session; do not persist.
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
---@field can_toggle boolean # Native play/pause toggle, independent of can_play and can_pause.
---@field can_next boolean
---@field can_previous boolean
---@field can_seek boolean

---@class IslandMedia
---@field current fun(): IslandMediaState?, string? # Nil without an error when no session is active.
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.media") when state changes.
---@field play fun(state: IslandMediaState): boolean, string?
---@field pause fun(state: IslandMediaState): boolean, string?
---@field toggle fun(state: IslandMediaState): boolean, string?
---@field next fun(state: IslandMediaState): boolean, string?
---@field previous fun(state: IslandMediaState): boolean, string?
---@field seek fun(state: IslandMediaState, seconds: number): boolean, string?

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
