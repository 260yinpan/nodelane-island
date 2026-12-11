--[[
==IslandPlugin==
@id          timer
@name        计时器
@description 常驻倒计时、预设切换、快捷加时与到期提醒
@version     0.1.0
@author      Island
@api         1
@icon        Timer
==/IslandPlugin==

==Settings==
[minutes]
type = "number"
label = "默认倒计时"
default = 25
min = 0
max = 1000000
unit = "分钟"

[presets]
type = "tags"
label = "计时预设"
default = [5, 15, 25, 45]
item_type = "float"
unit = "分钟"
unique = true
min = 0
max = 1000000

[step_seconds]
type = "number"
label = "每次加时"
default = 60
min = 1
step = 1
unit = "秒"

[accent]
type = "color"
label = "计时器强调色"
default = "#FF9F0A"
==/Settings==

==Channels==
[timer]
label = "倒计时"
description = "显示当前倒计时、预设与快捷操作。"
kind     = "activity"
resident = "always"

[done]
label = "计时结束"
description = "倒计时归零时提醒。"
kind  = "alert"
level = "banner"
==/Channels==
]]
local ffi = require "ffi"
ffi.cdef [[ uint64_t __stdcall GetTickCount64(void); ]]

local ui = island.ui
local act, tick, done_alert

local function contrast_on_black(r, g, b, alpha)
  local function linear(c)
    local s = (c / 255) * (alpha / 255)
    return s <= 0.04045 and s / 12.92 or ((s + 0.055) / 1.055) ^ 2.4
  end
  return 1 + 20 * (0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
end

local function readable_accent(color)
  if type(color) ~= "string" or not (color:match("^#%x%x%x%x%x%x$")
      or color:match("^#%x%x%x%x%x%x%x%x$")) then return nil end
  local function byte(i) return tonumber(color:sub(i, i + 1), 16) end
  local r, g, b, alpha = byte(2), byte(4), byte(6), byte(8) or 255
  if contrast_on_black(r, g, b, alpha) >= 4.5 then return color end

  local light = (math.max(r, g, b) + math.min(r, g, b)) / 2
  local function at_lightness(target)
    -- 固定 HSL 色相和饱和度时，各通道与明度的差正比于 min(L, 1-L)。
    local span = math.min(light, 255 - light)
    local scale = span > 0 and (255 - target) / span or 0
    local function lift(c) return math.floor(target + (c - light) * scale + 0.5) end
    return lift(r), lift(g), lift(b)
  end
  -- 8 位 RGB 的明度为 (max + min) / 510，按实际输出字节找第一个达标值。
  local lo, hi = math.max(2 * light, math.ceil(0.58 * 510)), 510
  while lo < hi do
    local mid = math.floor((lo + hi) / 2)
    local nr, ng, nb = at_lightness(mid / 2)
    if contrast_on_black(nr, ng, nb, 255) >= 4.5 then hi = mid else lo = mid + 1 end
  end
  local nr, ng, nb = at_lightness(lo / 2)
  return string.format("#%02X%02X%02X", nr, ng, nb)
end

local function finite_number(value)
  local n = tonumber(value)
  if n and n > -math.huge and n < math.huge then return n end
end

local function preset_minutes(value)
  local n = finite_number(value)
  if n and n <= 1e6 then
    -- LuaJIT 的 math.max(0, -0.0) 会把负零带入预设文字。
    return n > 0 and n or 0
  end
end

local max_seconds = 2^53 - 1

local function sanitize_settings(raw, fallback)
  local function previous(key)
    island.log.warn("计时器 Settings 的 " .. key .. " 无效，沿用有效值")
    return fallback[key]
  end
  local minutes = preset_minutes(raw.minutes) or previous("minutes")
  local step = finite_number(raw.step_seconds) or previous("step_seconds")
  local values = raw.presets
  local presets
  -- TOML 数组从 1 连续编号；非空 TOML 表只有字符串键。
  if type(values) == "table" and (values[1] ~= nil or next(values) == nil) then
    presets = {}
    local seen = {}
    for _, value in ipairs(values) do
      local m = preset_minutes(value)
      if m and not seen[m] then
        presets[#presets + 1] = m
        seen[m] = true
      end
    end
  else
    presets = previous("presets")
  end
  return {
    minutes = minutes, step_seconds = math.min(max_seconds, math.max(1, math.floor(step + 0.5))),
    presets = presets, accent = readable_accent(raw.accent) or previous("accent"),
  }
end

local cfg = sanitize_settings(island.settings, {
  minutes = 25, step_seconds = 60, presets = { 5, 15, 25, 45 }, accent = "#FF9F0A",
})

local function fmt_time(seconds)
  seconds = math.ceil(seconds)
  local minutes = math.floor(seconds / 60)
  if seconds < 3600 then
    return string.format("%02d:%02d", minutes, seconds % 60)
  end
  return string.format("%d:%02d:%02d", math.floor(minutes / 60), minutes % 60, seconds % 60)
end

local function preset_state(minutes)
  -- 先换成整秒，避免 8.3 分钟的浮点尾差延长一拍。
  local seconds = math.floor(minutes * 60 + 0.5)
  return { preset_min = minutes, preset_sec = seconds, left = seconds, total = seconds, running = false }
end

local function at_preset(s)
  return not s.running and s.left == s.total and s.total == s.preset_sec
end

local function cancel_tick()
  if tick then
    tick:cancel()
    tick = nil
  end
end

local function reset_to(minutes)
  cancel_tick()
  act:set(preset_state(minutes))
end

local show_done
local function finish_round(minutes)
  reset_to(minutes)
  show_done(minutes)
end

local function start_countdown(left, total)
  if left <= 0 then
    finish_round(act.state.preset_min)
    return
  end
  cancel_tick()
  local last_tick = tonumber(ffi.C.GetTickCount64())
  act:set { left = left, total = total, running = true }
  tick = island.every(1000, function()
    -- 保留不足一秒的余量；消息泵延迟或系统唤醒后一次补齐经过的整秒。
    local now = tonumber(ffi.C.GetTickCount64())
    local elapsed = math.max(1, math.floor((now - last_tick) / 1000))
    last_tick = last_tick + elapsed * 1000
    local s = act.state
    if s.left <= elapsed then
      finish_round(s.preset_min)
    else
      act:set { left = s.left - elapsed }
    end
  end)
end

local function on_toggle()
  local s = act.state
  if s.running then
    cancel_tick()
    act:set { running = false }
  else
    start_countdown(s.left, s.total)
  end
end

local function on_reset()
  reset_to(act.state.preset_min)
end

local function on_cycle_preset()
  local current, presets = act.state.preset_min, cfg.presets
  local next_min = presets[1] or cfg.minutes
  for i, minutes in ipairs(presets) do
    if minutes == current then
      next_min = presets[i + 1] or presets[1]
      break
    end
  end
  reset_to(next_min)
end

local function on_add_step()
  local s = act.state
  -- 超大步长或多次加时后，剩余时间仍须能用 Lua number 精确减去一秒。
  local left = math.min(s.left + cfg.step_seconds, max_seconds)
  act:set { left = left, total = math.max(s.total, left) }
end

local function badge(name, color, side, corner, glyph)
  return ui.zstack { align = "center",
    ui.canvas(side, side, function(g)
      g:rect(0, 0, side, side, { corner = corner, color = color:sub(1, 7) .. "33" })
    end),
    ui.symbol(name, { size = glyph, color = color }),
  }
end

local function on_ack_done()
  done_alert:dismiss()
  done_alert = nil
end

local function on_restart_round()
  on_ack_done()
  local seconds = act.state.preset_sec
  start_countdown(seconds, seconds)
end

local function done_view(minutes)
  return {
    compact = {
      leading = ui.symbol("Bell", { size = 16, color = cfg.accent }),
      trailing = ui.text("计时结束", { style = "label", color = "#FFFFFFFF" }),
    },
    expanded = {
      size = "s",
      leading = badge("Bell", cfg.accent, 52, 14, 24),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text("计时结束", { style = "title", color = "#FFFFFFFF" }),
        ui.text(minutes .. " 分钟预设", { style = "subtitle", color = "#EBEBF5B8" }),
      },
      trailing = ui.hstack { spacing = 8, align = "center",
        ui.button(ui.symbol("Refresh", { size = 16, color = "#FFFFFFFF" }),
          on_restart_round, { key = "again", frame = { w = 36, h = 36 } }),
        ui.button(ui.symbol("Check", { size = 16, color = "#30D158FF" }),
          on_ack_done, { key = "ack", accent = "#30D158FF", frame = { w = 36, h = 36 } }),
      },
    },
  }
end

show_done = function(minutes)
  done_alert = island.alert {
    id = "done", channel = "done", duration = 4, accent = "#30D158",
    on_end = function() done_alert = nil end,
    view = function() return done_view(minutes) end,
  }
end

local function dial(progress, side, glyph)
  return ui.zstack { align = "center",
    ui.ring(progress, { key = "ring", color = cfg.accent, frame = { w = side, h = side } }),
    ui.symbol("Timer", { size = glyph, color = cfg.accent }),
  }
end

local col_w = (340 - 20) / 3
local col_frame = { w = col_w, h = 38 }

local function reset_view(s)
  if at_preset(s) then
    return ui.zstack { key = "reset_off", frame = col_frame,
      ui.canvas(col_w, 38, function(g)
        g:rect(0, 0, col_w, 38, { corner = 19, color = "#FFFFFF1A" })
      end, { opacity = 0.5 }),
      ui.text("重置", { style = "label", color = "#EBEBF547" }),
    }
  end
  return ui.button(ui.text("重置", { style = "label", color = "#FFFFFFFF" }),
    on_reset, { key = "reset", frame = col_frame })
end

local function timer_view(s)
  local time = fmt_time(s.left)
  local paused = s.left < s.total
  local caption = s.running and "正在倒计时" or (paused and "已暂停" or s.preset_min .. " 分钟预设")
  local toggle = s.running and "暂停" or (paused and "继续" or "开始")
  local step = cfg.step_seconds
  local add = step % 60 == 0 and "+" .. (step / 60) .. " 分钟" or "+" .. step .. " 秒"
  local progress = s.total > 0 and math.min(1, math.max(0, 1 - s.left / s.total)) or 0
  return {
    compact = {
      leading = ui.symbol("Timer", { size = 16, color = cfg.accent }),
      trailing = ui.text(time, { key = "left", style = "metric",
        color = s.running and "#FFFFFFFF" or "#EBEBF5B8", transition = "numeric" }),
    },
    minimal = dial(progress, 22, 14),
    expanded = {
      size = "m",
      leading = dial(progress, 48, 20),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text(time, { key = "left", style = "kpi", color = "#FFFFFFFF", lines = 1, transition = "numeric" }),
        ui.text(caption, { key = "sub", style = "caption", color = "#EBEBF58A", lines = 1, transition = "blur" }),
      },
      trailing = ui.button(ui.hstack { spacing = 4, align = "center",
        ui.symbol("Clock", { size = 14, color = "#EBEBF5B8" }),
        ui.text(s.preset_min .. "m", { key = "preset_val", style = "metric", color = "#EBEBF5B8", transition = "numeric" }),
      }, on_cycle_preset, { key = "preset", frame = { w = 72, h = 36 } }),
      bottom = ui.hstack { spacing = 10, align = "center",
        ui.button(ui.text(toggle, { style = "label", color = cfg.accent, transition = "blur" }),
          on_toggle, { key = "toggle", accent = cfg.accent, frame = col_frame }),
        reset_view(s),
        ui.button(ui.text(add, { style = "label", color = "#FFFFFFFF" }),
          on_add_step, { key = "add", frame = col_frame }),
      },
    },
  }
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "timer" then
    local s = preset_state(cfg.minutes)
    s.running, s.left = true, math.floor(s.total / 2)
    return { view = timer_view(s), accent = cfg.accent:sub(1, 7) }
  elseif request.kind == "alert" and request.channel == "done" then
    return { view = done_view(cfg.minutes), accent = "#30D158" }
  end
end)

local function publish(s)
  act = island.activity {
    id = "timer", channel = "timer", priority = 80, accent = cfg.accent,
    state = s, view = timer_view,
  }
end

island.on("unload", cancel_tick)
island.on("settings", function(settings)
  local next_cfg = sanitize_settings(settings, cfg)
  local s = act and act.state or preset_state(next_cfg.minutes)
  if next_cfg.minutes ~= cfg.minutes and at_preset(s) then
    s = preset_state(next_cfg.minutes)
  end
  local accent_changed = cfg.accent ~= next_cfg.accent
  cfg = next_cfg
  publish(s)
  if accent_changed and done_alert then done_alert:update {} end
end)

publish(preset_state(cfg.minutes))
