--[[
==IslandPlugin==
@id          media
@name        正在播放
@description 系统媒体会话曲目状态与播控
@version     0.1.0
@author      Island
@api         1
==/IslandPlugin==

==Settings==
accent        = "#30D158"
show_progress = true
==/Settings==

==Channels==
[playback]
kind     = "activity"
resident = "always"
==/Channels==
]]
local media = require "island.media"
local utf8 = require "island.utf8"
local ui, cfg = island.ui, island.settings
local activity_id = "playback"
local primary, secondary, tertiary = "#FFFFFFFF", "#EBEBF5B8", "#EBEBF58A"
local act, presentation, tick, last_read_error
local toggle_details

local function fmt_time(seconds)
    return string.format("%d:%02d", math.floor(seconds / 60), math.floor(seconds % 60))
end

local function accent_20(accent)
    return accent:sub(1, 7) .. "33"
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
            g:rect(0, 0, 56, 56, { corner = 16, color = accent_20(cfg.accent) })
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
island.on("settings", function(new_cfg)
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
