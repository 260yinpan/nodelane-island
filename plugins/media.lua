--[[
==IslandPlugin==
@id          media
@name        正在播放
@description 系统媒体会话曲目状态与播控
@version     0.1.0
@author      Island
@api         1
@icon        Music
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "媒体强调色"
default = "#30D158"

[show_progress]
type = "toggle"
label = "显示播放进度"
default = true
==/Settings==

==Channels==
[playback]
label = "正在播放"
description = "系统媒体会话活跃时显示曲目与播控。"
kind     = "activity"
resident = "always"
==/Channels==
]]
local media = require "island.media"
local utf8 = require "island.utf8"
local ui = island.ui
local activity_id = "playback"
local primary, secondary, tertiary = "#FFFFFFFF", "#EBEBF5B8", "#EBEBF58A"
local act, presentation, tick, last_read_error
local toggle_details

-- Color::guarded_accent uses f32. Rounding can change both the 4.5 cutoff and an sRGB byte.
local float = require("ffi").typeof("float")
local function f32(value)
    return tonumber(float(value))
end

local function linear(byte)
    local c = byte / 255
    if c <= 0.04045 then return c / 12.92 end
    return ((c + 0.055) / 1.055) ^ 2.4
end

local function contrast_on_black(r, g, b)
    local luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    return f32((luminance + 0.05) / 0.05)
end

local function chroma_limit(l)
    return f32(1 - math.abs(f32(2 * l - 1)))
end

local function rgb_to_hsl(r, g, b)
    local hi, lo = math.max(r, g, b), math.min(r, g, b)
    local l, delta = f32(hi + lo) * 0.5, f32(hi - lo)
    if delta == 0 then return 0, 0, l end

    local function slope(a, b) return f32(f32(a - b) / delta) end
    local h
    if hi == r then h = f32(slope(g, b) % 6)
    elseif hi == g then h = f32(slope(b, r) + 2)
    else h = f32(slope(r, g) + 4) end
    return f32(h / 6), math.min(1, f32(delta / chroma_limit(l))), l
end

local function hsl_to_rgb(h, s, l)
    local c, hp = f32(chroma_limit(l) * s), f32(h * 6)
    local x = f32(c * f32(1 - math.abs(f32(hp % 2 - 1))))
    local m = f32(l - c * 0.5)
    local function byte(v) return math.floor(f32(f32(v + m) * 255) + 0.5) end
    local hi, mid, lo = byte(c), byte(x), byte(0)
    if hp < 1 then return hi, mid, lo end
    if hp < 2 then return mid, hi, lo end
    if hp < 3 then return lo, hi, mid end
    if hp < 4 then return lo, mid, hi end
    if hp < 5 then return mid, lo, hi end
    return hi, lo, mid
end

local function guarded_accent(accent)
    local r = tonumber(accent:sub(2, 3), 16)
    local g = tonumber(accent:sub(4, 5), 16)
    local b = tonumber(accent:sub(6, 7), 16)
    if contrast_on_black(r, g, b) >= 4.5 then return accent:sub(1, 7):upper() end

    local h, s, l = rgb_to_hsl(f32(r / 255), f32(g / 255), f32(b / 255))
    local lo, hi = math.max(f32(0.58), l), 1
    r, g, b = hsl_to_rgb(h, s, lo)
    if contrast_on_black(r, g, b) >= 4.5 then return string.format("#%02X%02X%02X", r, g, b) end
    for _ = 1, 20 do
        local mid = f32(lo + hi) * 0.5
        if contrast_on_black(hsl_to_rgb(h, s, mid)) >= 4.5 then hi = mid else lo = mid end
    end
    return string.format("#%02X%02X%02X", hsl_to_rgb(h, s, hi))
end

local function normalize_settings(raw)
    local accent, show_progress = raw.accent, raw.show_progress
    if type(accent) ~= "string" or (#accent ~= 7 and #accent ~= 9) or not accent:match("^#%x+$") then
        island.log.warn("Expected accent in #RRGGBB or #RRGGBBAA format. Using #30D158.")
        accent = "#30D158"
    end
    if type(show_progress) ~= "boolean" then
        island.log.warn("Expected a boolean for show_progress. Using true.")
        show_progress = true
    end
    return { accent = guarded_accent(accent), show_progress = show_progress }
end

local cfg = normalize_settings(island.settings)

local function fmt_time(seconds)
    return string.format("%d:%02d", math.floor(seconds / 60), math.floor(seconds % 60))
end

local heights = { 6, 14, 10, 20, 12, 16, 8 }
local function track_seed(s)
    local seed = 0
    for _, code in utf8.codes(s.title .. "\0" .. s.artist .. "\0" .. s.album) do
        seed = (31 * seed + code) % #heights
    end
    return seed
end

local function spectrum(s)
    local color = s.playing and cfg.accent or tertiary
    return ui.canvas(26, 22, function(g)
        for i = 0, 6 do
            local h = s.playing and heights[(i + s.seed) % 7 + 1] or 4
            g:rect(i * 4, (22 - h) * 0.5, 2, h, { corner = 1, color = color })
        end
    end, { key = "spectrum" })
end

local cover_opts = {
    compact  = { key = "cover", size = 20, corner = 6 },
    minimal  = { key = "cover", size = 22, corner = 11 },
    expanded = { key = "cover", size = 56, corner = 16 },
}

local function decode_cover(bytes)
    local images = {}
    if bytes ~= "" then
        local source = { bytes = bytes }
        for p, opts in pairs(cover_opts) do
            local ok, image = pcall(ui.image, source, opts)
            if not ok then return {} end
            images[p] = image
        end
    end
    return images
end

local function music_icon(size, color)
    return ui.symbol("Music", { key = "cover_icon", size = size, color = color })
end

local function badge()
    return ui.zstack { align = "center",
        ui.canvas(56, 56, function(g)
            g:rect(0, 0, 56, 56, { corner = 16, color = cfg.accent .. "33" })
        end),
        music_icon(24, cfg.accent),
    }
end

local col_w = (340 - 20) / 3
local control_frame = { w = col_w, h = 38 }
local function control(key, name, size, enabled, action, accent)
    local glyph = ui.symbol(name, { size = size, color = enabled and (accent or primary) or "#FFFFFF40" })
    if enabled then
        return ui.button(glyph, action, { key = key, frame = control_frame, accent = accent })
    end
    return ui.zstack { key = key .. "_off", frame = control_frame, glyph }
end

local function show_timeline(s)
    return cfg.show_progress and s.details and s.duration > 0
end

local function view(s)
    local title = s.title ~= "" and s.title or "正在播放"
    local artist = s.artist ~= "" and s.artist or (s.album ~= "" and s.album or "未知艺术家")
    local bars = spectrum(s)
    local trailing = bars
    if cfg.show_progress and s.duration > 0 then
        trailing = ui.button(bars, toggle_details, { key = "toggle_details", frame = { w = 36, h = 36 } })
    end
    local bottom = ui.hstack { spacing = 10, align = "center",
        control("prev", "Previous", 16, s.can_previous, media.previous),
        control("play", s.playing and "Pause" or "Play", 20, s.can_toggle, media.toggle, cfg.accent),
        control("next", "Next", 16, s.can_next, media.next),
    }
    local timeline = show_timeline(s)
    if timeline then
        bottom = ui.vstack { spacing = 8, align = "start",
            ui.progress(math.min(1, math.max(0, s.position / s.duration)), { key = "bar", color = cfg.accent }),
            ui.hstack { spacing = 8, align = "center",
                ui.text(fmt_time(s.position), { key = "pos", style = "caption", color = tertiary, transition = "numeric" }),
                ui.spacer(0),
                ui.text(fmt_time(s.duration), { key = "dur", style = "caption", color = tertiary, transition = "blur" }),
            },
            ui.spacer(0),
            bottom,
        }
    end
    return {
        compact = {
            leading = ui.hstack { spacing = 6, align = "center",
                s.images.compact or music_icon(16, cfg.accent),
                ui.text(title, { key = "title", style = "label", color = primary, lines = 1, transition = "blur" }),
            },
            trailing = bars,
        },
        minimal = s.images.minimal or music_icon(16, s.playing and cfg.accent or secondary),
        expanded = {
            size = timeline and "l" or "m",
            leading = s.images.expanded or badge(),
            center = ui.vstack { spacing = 2, align = "start",
                ui.text(title, { key = "title", style = "title", color = primary, lines = 1, transition = "blur" }),
                ui.text(artist, { key = "artist", style = "subtitle", color = secondary, lines = 1, transition = "blur" }),
            },
            trailing = trailing,
            bottom = bottom,
        },
    }
end

local function stop_tick()
    if tick then
        tick:cancel()
        tick = nil
    end
end

local function needs_tick(s)
    return presentation == "expanded" and s.playing and show_timeline(s) and s.position < s.duration
end

local function publish(s, accent_changed)
    if not act or accent_changed then
        act = island.activity {
            id = activity_id, channel = "playback", priority = 70, accent = cfg.accent,
            state = s, view = view,
        }
    else
        act:set(s)
    end
    if not needs_tick(s) then
        stop_tick()
    elseif not tick then
        tick = island.every(1000, function()
            local state = act.state
            local position = math.min(state.duration, state.position + 1)
            act:set { position = position }
            if position == state.duration then stop_tick() end
        end)
    end
end

local function refresh(details, accent_changed)
    local s, err = media.current()
    if not s or s.status == "closed" then
        stop_tick()
        if act then
            act:finish()
            act = nil
        end
        if err and err ~= last_read_error then island.log.warn(err) end
        last_read_error = err
        return
    end
    last_read_error = nil
    local previous = act and act.state
    if details == nil then details = not previous or previous.details end
    s.details = details
    s.seed = track_seed(s)
    -- An absent key cannot clear a previous cover in an Activity's shallow state merge.
    s.cover = s.cover or ""
    s.images = previous and previous.cover == s.cover and previous.images or decode_cover(s.cover)
    stop_tick()
    publish(s, accent_changed)
end

toggle_details = function()
    if act.state.details then
        stop_tick()
        act:set { details = false }
    else
        -- The playhead can advance while the timeline is folded.
        refresh(true)
    end
end

island.preview(function(request)
    if request.kind == "activity" and request.channel == "playback" then
        local track = {
            title = "海岸线", artist = "岛屿乐队", album = "沿途",
            position = 96, duration = 243, images = {}, playing = true, details = true,
            can_previous = true, can_toggle = true, can_next = true,
        }
        track.seed = track_seed(track)
        return { view = view(track), accent = cfg.accent }
    end
end)

island.on("presentation", function(id, p)
    if id ~= activity_id or p == presentation then return end
    -- The host can retain this Presentation across a reload or a coalesced End/Upsert.
    presentation = p
    if not act then return end
    local s = act.state
    if p == "expanded" and s.playing and show_timeline(s) then
        refresh()
    else
        stop_tick()
    end
end)
island.on("settings", function(raw)
    local new_cfg = normalize_settings(raw)
    local accent_changed = cfg.accent ~= new_cfg.accent
    cfg = new_cfg
    if not act then return end
    local s = act.state
    if needs_tick(s) and not tick then
        refresh(nil, accent_changed)
    else
        publish(s, accent_changed)
    end
end)
island.on("island.media", function() refresh() end)
local watch, err = media.watch()
if err then island.log.warn(err) end
island.on("unload", function()
    stop_tick()
    if watch then watch:cancel() end
end)
refresh()
