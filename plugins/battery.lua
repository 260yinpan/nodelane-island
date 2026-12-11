--[[
==IslandPlugin==
@id          battery
@name        电池
@description 电量按需指示与充电、低电量、电量告急分级提醒
@version     0.1.0
@author      Island
@api         1
@icon        Battery
==/IslandPlugin==

==Settings==
[low]
type = "slider"
label = "低电量预警阈值"
default = 20
min = 5
max = 60
step = 1
unit = "%"
gte = "critical"

[critical]
type = "slider"
label = "电量告急阈值"
default = 10
min = 3
max = 40
step = 1
unit = "%"
lte = "low"
==/Settings==

==Channels==
[level]
label = "电量"
description = "按需查看当前电量、供电状态与剩余时长。"
kind     = "activity"
resident = "on_demand"

[charging]
label = "接通电源"
description = "从电池供电切换到外部电源时提示。"
kind  = "alert"
level = "peek"

[low]
label = "低电量预警"
description = "放电时达到预警阈值时提示。"
kind  = "alert"
level = "banner"

[critical]
label = "电量告急"
description = "放电时达到告急阈值时提醒连接电源。"
kind  = "alert"
level = "prominent"
==/Channels==
]]

local power = require "island.power"
local ui = island.ui
local green, orange, red = "#30D158FF", "#FF9F0AFF", "#FF453AFF"
local primary, secondary, tertiary = "#FFFFFFFF", "#EBEBF5B8", "#EBEBF58A"
local plugged_idle = "电源供电，未在充电"

local function normalize_settings(raw)
  local function threshold(key, default)
    local value = tonumber(raw[key])
    if value and math.abs(value) < math.huge then
      return math.max(0, math.min(100, math.floor(value)))
    end
    island.log.warn(string.format("电量阈值 %s 无效，使用默认值 %d%%", key, default))
    return default
  end
  local low, critical = threshold("low", 20), threshold("critical", 10)
  return { low = math.max(low, critical), critical = critical }
end

local cfg = normalize_settings(island.settings)

local function badge(sym, accent, side, corner, glyph)
  return ui.zstack {
    ui.canvas(side, side, function(g)
      g:rect(0, 0, side, side, { corner = corner, color = accent:sub(1, 7) .. "33" })
    end),
    ui.symbol(sym, { size = glyph, color = accent }),
  }
end

local function percentage(pct, style, color, key)
  return ui.text(pct .. "%", { key = key, style = style, color = color, transition = "numeric" })
end

local function caption(text)
  return ui.text(text, { style = "caption", color = tertiary, transition = "blur" })
end

local function remaining_time(seconds)
  if not seconds then return nil end
  local minutes = math.max(1, math.floor(seconds / 60))
  if minutes >= 60 then
    return string.format("预计剩余 %d 小时 %d 分", math.floor(minutes / 60), minutes % 60)
  end
  return string.format("预计剩余 %d 分钟", minutes)
end

local function level_style(s)
  if s.plugged then return "BatteryCharging", green, primary end
  if s.percent <= cfg.critical then return "BatteryLow", red, red end
  if s.percent <= cfg.low then return "BatteryLow", orange, orange end
  return "Battery", green, primary
end

local function level_state(s, estimate)
  local sym, accent, pct_color = level_style(s)
  local title, sub = "电池供电", estimate or "正在使用电池放电"
  if s.plugged then
    title, sub = "电源已接通", plugged_idle
    if s.status == "discharging" then
      sub = "供电不足，电池仍在放电"
    elseif s.percent >= 100 then
      sub = "电池已充满"
    elseif s.charging then
      title, sub = "正在充电", "正在为电池充电"
    end
  end
  return {
    pct = s.percent, plugged = s.plugged, saver = s.saver,
    sym = sym, accent = accent, pct_color = pct_color, low = cfg.low, critical = cfg.critical,
    title = title, sub = sub,
  }
end

local function level_changed(previous, state)
  for key, value in pairs(state) do
    if previous[key] ~= value then return true end
  end
  return false
end

local function level_views(s)
  local icon = ui.symbol(s.sym, { size = 16, color = s.accent })
  return {
    compact = { leading = icon, trailing = percentage(s.pct, "metric", s.pct_color, "pct") },
    minimal = icon,
    expanded = {
      size = "m",
      leading = badge(s.sym, s.accent, 56, 16, 24),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text(s.title, { key = "title", style = "title", color = primary, lines = 1, transition = "blur" }),
        ui.text(s.sub, { key = "sub", style = "subtitle", color = secondary, lines = 1, transition = "blur" }),
      },
      trailing = percentage(s.pct, "kpi", s.pct_color, "pct"),
      bottom = ui.vstack { spacing = 6, align = "start",
        ui.progress(math.min(1, math.max(0, s.pct / 100)), { key = "bar", color = s.accent }),
        ui.hstack { spacing = 8, align = "center",
          caption(s.saver and "节电模式已开启" or ("低电量提醒 " .. s.low .. "%")),
          ui.spacer(0),
          caption(s.plugged and "交流电源已连接" or ("告急提醒 " .. s.critical .. "%")),
        },
      },
    },
  }
end

local function alert_compact(sym, title, label_color, pct, accent, key)
  return {
    leading = ui.hstack { spacing = 6, align = "center",
      ui.symbol(sym, { size = 16, color = accent }),
      ui.text(title, { style = "label", color = label_color, lines = 1 }),
    },
    trailing = percentage(pct, "metric", accent, key),
  }
end

local function charging_views(s)
  local pct = s.percent
  local label, sub = "已接通", plugged_idle
  if pct >= 100 then
    label, sub = "已充满", "电池已充满"
  elseif s.charging then
    label, sub = "充电中", "正在充电"
  end
  return {
    compact = alert_compact("BatteryCharging", label, primary, pct, green, "pct"),
    expanded = {
      size = "s",
      leading = badge("BatteryCharging", green, 52, 14, 24),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text("已连接电源", { style = "title", color = primary }),
        ui.text(sub, { style = "subtitle", color = secondary }),
      },
      trailing = percentage(pct, "metric", green, "pct"),
    },
  }
end

local alerts = {}

local function dismiss(id)
  if alerts[id] then
    alerts[id]:dismiss()
    alerts[id] = nil
  end
end

local function publish_alert(id, view, accent, duration, ttl)
  if alerts[id] then
    alerts[id]:update { view = view }
  else
    alerts[id] = island.alert {
      id = id, channel = id, view = view, accent = accent:sub(1, 7), duration = duration, ttl = ttl,
      on_end = function() alerts[id] = nil end,
    }
  end
end

local function low_views(pct)
  return {
    compact = alert_compact("BatteryLow", "电量偏低", primary, pct, orange),
    expanded = {
      size = "s",
      leading = badge("BatteryLow", orange, 52, 14, 24),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text("电量偏低", { style = "title", color = primary, lines = 1 }),
        ui.text("剩余 " .. pct .. "%", { style = "subtitle", color = secondary, lines = 1, transition = "blur" }),
      },
      trailing = ui.button(ui.symbol("Dismiss", { size = 16, color = secondary }),
        function() dismiss("low") end, { key = "dismiss", frame = { w = 36, h = 36 } }),
    },
  }
end

local function critical_views(pct, estimate)
  return {
    compact = alert_compact("Warning", "电量告急", red, pct, red),
    expanded = {
      size = "l",
      leading = badge("Warning", red, 64, 20, 28),
      center = ui.vstack { spacing = 2, align = "start",
        ui.text("电量告急", { style = "title", color = primary, lines = 1 }),
        ui.text("请立即连接电源，防止系统休眠或关机", { style = "subtitle", color = secondary, lines = 1 }),
      },
      trailing = percentage(pct, "kpi", red, "pct"),
      bottom = ui.vstack { spacing = 10, align = "start",
        ui.progress(math.max(0.01, pct / 100), { color = red }),
        caption(estimate or "请保存正在处理的工作"),
        ui.spacer(0),
        ui.button(ui.text("知道了", { style = "label", color = red }), function() dismiss("critical") end,
          { key = "dismiss", accent = red, frame = { w = 432, h = 38 } }),
      },
    },
  }
end

local level
local low_latched, critical_latched = false, false

island.preview(function(request)
  if request.kind == "activity" and request.channel == "level" then
    local state = level_state({ percent = 76, plugged = false, saver = false }, remaining_time(7200))
    return { view = level_views(state), accent = state.accent:sub(1, 7) }
  end
  if request.kind ~= "alert" then return end
  if request.channel == "charging" then
    return { view = charging_views { percent = 58, charging = true }, accent = green:sub(1, 7) }
  elseif request.channel == "low" then
    return { view = low_views(cfg.low), accent = orange:sub(1, 7) }
  elseif request.channel == "critical" then
    return { view = critical_views(cfg.critical, remaining_time(300)), accent = red:sub(1, 7) }
  end
end)

local function refresh()
  local s, err = power.status()
  if not s then
    island.log.warn(err)
    return
  end

  local pct = s.percent
  if s.plugged then
    low_latched, critical_latched = false, false
  end
  if not s.has_battery or pct == nil then
    if level then
      level:finish()
      level = nil
    end
    dismiss("charging")
    dismiss("low")
    dismiss("critical")
    return
  end

  local previous = level and level.state
  local estimate = remaining_time(s.remaining_seconds)
  local state = level_state(s, estimate)
  -- set 只更新 state；强调色改变时以同一 id 接管 Activity。
  if not previous or previous.accent ~= state.accent then
    level = island.activity {
      id = "level", channel = "level", priority = 30, accent = state.accent,
      state = state, view = level_views,
    }
  elseif level_changed(previous, state) then
    level:set(state)
  end

  if s.plugged then
    dismiss("low")
    dismiss("critical")
    if previous and not previous.plugged then
      publish_alert("charging", charging_views(s), green)
    end
    return
  end

  dismiss("charging")
  -- 调低阈值后立即撤回已不适用的 Alert，回滞锁仍按新阈值判断。
  if previous and cfg.low < previous.low and pct > cfg.low then dismiss("low") end
  if previous and cfg.critical < previous.critical and pct > cfg.critical then dismiss("critical") end
  if pct >= cfg.low + 3 then low_latched = false end
  if pct >= cfg.critical + 3 then critical_latched = false end
  -- Settings 变更也可能让当前电量重新进入在场 Alert 的区间。
  local changed = not previous or pct ~= previous.pct or cfg.low ~= previous.low or cfg.critical ~= previous.critical
  if pct <= cfg.critical then
    low_latched = true
    dismiss("low")
    if not critical_latched or (alerts.critical and (changed or state.sub ~= previous.sub)) then
      publish_alert("critical", critical_views(pct, estimate), red)
      critical_latched = true
    end
  elseif pct <= cfg.low and (not low_latched or (alerts.low and changed)) then
    publish_alert("low", low_views(pct), orange, 3, 10)
    low_latched = true
  end
end

island.on("island.power", refresh)
island.on("settings", function(settings)
  cfg = normalize_settings(settings)
  refresh()
end)
local watch, err = power.watch()
if watch then
  island.on("unload", function() watch:cancel() end)
else
  island.log.warn(err)
end
refresh()
