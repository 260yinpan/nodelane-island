--[[
==IslandPlugin==
@id          timer
@name        计时器
@description 常驻倒计时、预设切换、快捷加时与到期提醒
@version     0.1.0
@author      Island
@api         1
==/IslandPlugin==

==Settings==
minutes      = 25
presets      = [5, 15, 25, 45]
step_seconds = 60
accent       = "#FF9F0A"
==/Settings==

==Channels==
[timer]
kind     = "activity"
resident = "always"

[done]
kind  = "alert"
level = "banner"
==/Channels==
]]
local ffi = require "ffi"
ffi.cdef [[ uint64_t __stdcall GetTickCount64(void); ]]

local ui, cfg = island.ui, island.settings
local act, tick, done_alert

local function fmt_time(seconds)
  seconds = math.ceil(seconds)
  local minutes = math.floor(seconds / 60)
  if seconds < 3600 then
    return string.format("%02d:%02d", minutes, seconds % 60)
  end
  return string.format("%d:%02d:%02d", math.floor(minutes / 60), minutes % 60, seconds % 60)
end

local function preset_state(minutes)
  minutes = math.max(0, minutes)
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
  local left = s.left + cfg.step_seconds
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

show_done = function(minutes)
  done_alert = island.alert {
    id = "done", channel = "done", duration = 4, accent = "#30D158",
    on_end = function() done_alert = nil end,
    view = function()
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
    end,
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

local function publish(s)
  act = island.activity {
    id = "timer", channel = "timer", priority = 80, accent = cfg.accent,
    state = s, view = timer_view,
  }
end

island.on("unload", cancel_tick)
island.on("settings", function(settings)
  local s = act.state
  if settings.minutes ~= cfg.minutes and at_preset(s) then
    s = preset_state(settings.minutes)
  end
  local accent_changed = cfg.accent ~= settings.accent
  cfg = settings
  publish(s)
  if accent_changed and done_alert then done_alert:update {} end
end)

publish(preset_state(cfg.minutes))
