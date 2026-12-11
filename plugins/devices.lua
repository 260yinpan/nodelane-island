--[[
==IslandPlugin==
@id          devices
@name        设备连接
@description 蓝牙与音频外设连接、断开提示
@version     0.1.0
@author      Island
@api         1
==/IslandPlugin==

==Settings==
accent            = "#0A84FF"
show_disconnected = true
==/Settings==

==Channels==
[connected]
kind  = "alert"
level = "banner"

[disconnected]
kind  = "alert"
level = "peek"
==/Channels==
]]
local devices = require "island.devices"
local ui, cfg = island.ui, island.settings

local kinds = {
  headphones = { symbol = "Headphones", label = "耳机" },
  speaker    = { symbol = "Volume",     label = "音频输出" },
  microphone = { symbol = "Mic",        label = "音频输入" },
  phone      = { symbol = "Phone",      label = "手机音频" },
  camera     = { symbol = "Video",      label = "视频设备" },
  bluetooth  = { symbol = "Bluetooth",  label = "蓝牙设备" },
}

local white, secondary, green = "#FFFFFFFF", "#EBEBF5B8", "#30D158FF"

local function badge(symbol, color, fill)
  return ui.zstack {
    align = "center",
    ui.canvas(52, 52, function(g)
      g:rect(0, 0, 52, 52, { corner = 14, color = fill })
    end),
    ui.symbol(symbol, { size = 24, color = color }),
  }
end

local function compact_leading(name, symbol, color)
  return ui.hstack {
    spacing = 6, align = "center",
    ui.symbol(symbol, { size = 16, color = color }),
    ui.text(name, { key = "name", style = "label", color = white, lines = 1, transition = "blur" }),
  }
end

local function battery_text(battery, color)
  return ui.text(battery .. "%", { key = "bat", style = "metric", color = color, transition = "numeric" })
end

local function connected_view(dev, kind)
  local compact_trailing, expanded_trailing
  local battery = dev.battery
  if battery ~= nil then
    compact_trailing = battery_text(battery, green)
    expanded_trailing = ui.hstack {
      spacing = 6, align = "center",
      ui.ring(math.min(1, math.max(0, battery / 100)), {
        color = battery <= 20 and "#FF9F0AFF" or green, frame = { w = 22, h = 22 },
      }),
      battery_text(battery, white),
    }
  else
    compact_trailing = ui.text("已连接", { style = "label", color = green })
    expanded_trailing = ui.symbol("Check", { size = 20, color = green })
  end
  return {
    compact = {
      leading = compact_leading(dev.name, kind.symbol, cfg.accent),
      trailing = compact_trailing,
    },
    expanded = {
      size = "s",
      leading = badge(kind.symbol, cfg.accent, cfg.accent:sub(1, 7) .. "33"),
      center = ui.vstack {
        spacing = 2, align = "start",
        ui.text(dev.name, { key = "name", style = "title", color = white, lines = 1, transition = "blur" }),
        ui.text("已连接 · " .. kind.label, {
          key = "sub", style = "subtitle", color = secondary, lines = 1, transition = "blur",
        }),
      },
      trailing = expanded_trailing,
    },
  }
end

local function disconnected_view(dev, kind)
  return {
    compact = {
      leading = compact_leading(dev.name, kind.symbol, secondary),
      trailing = ui.text("已断开", { style = "label", color = "#EBEBF58A" }),
    },
    expanded = {
      size = "s",
      leading = badge(kind.symbol, secondary, "#FFFFFF1A"),
      center = ui.vstack {
        spacing = 2, align = "start",
        ui.text(dev.name, { key = "name", style = "title", color = white, lines = 1 }),
        ui.text(kind.label .. "已断开连接", { style = "subtitle", color = secondary, lines = 1 }),
      },
    },
  }
end

local known, pending, alerts = {}, {}, {}
local have_baseline = false

local function snapshot()
  local rows, err = devices.list()
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
  if not have_baseline then
    for _, dev in ipairs(rows) do
      -- 保留冷枚举失败后，已由首个事件确定的窗前状态。
      if dev.connected ~= false and known[dev.id] == nil then known[dev.id] = true end
    end
    have_baseline = true
  end
  return rows
end

local function settle(event)
  local id = event.id
  pending[id] = nil
  local rows = snapshot()
  if not rows then return end

  -- 断开的设备可能已经移出列表，此时用末次事件中的名称与类别。
  local dev, online = event, false
  for _, row in ipairs(rows) do
    if row.id == id then
      dev, online = row, row.connected ~= false
      break
    end
  end
  local was_online = known[id] == true
  known[id] = online or nil
  if online == was_online then return end

  if not online and not cfg.show_disconnected then
    if alerts[id] then
      alerts[id]:dismiss()
      alerts[id] = nil
    end
    return
  end
  local kind = kinds[dev.kind] or kinds.bluetooth
  alerts[id] = island.alert {
    id = "device:" .. id,
    channel = online and "connected" or "disconnected",
    duration = 3, ttl = 10, accent = cfg.accent,
    view = online and connected_view(dev, kind) or disconnected_view(dev, kind),
    on_end = function() alerts[id] = nil end,
  }
end

snapshot()
local watch, err = devices.watch()
if not watch then
  island.log.warn("订阅设备事件失败", err)
  return
end

island.on("island.devices", function()
  for _, event in ipairs(devices.poll()) do
    local id = event.id
    if not have_baseline and known[id] == nil then
      -- watch 只为真实连接变化投递事件：首次断开前在线，首次连接前离线。
      known[id] = event.action == "disconnected"
    end
    if pending[id] then pending[id]:cancel() end
    pending[id] = island.after(250, function() settle(event) end)
  end
end)

island.on("settings", function(settings) cfg = settings end)

island.on("unload", function()
  watch:cancel()
  for _, timer in pairs(pending) do timer:cancel() end
end)
