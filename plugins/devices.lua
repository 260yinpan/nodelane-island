--[[
==IslandPlugin==
@id          devices
@name        设备连接
@description 蓝牙与音频外设连接、断开提示
@version     0.1.0
@author      Island
@api         1
@icon        Headphones
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "设备强调色"
default = "#0A84FF"

[show_disconnected]
type = "toggle"
label = "提示设备断开"
default = true
==/Settings==

==Channels==
[connected]
label = "设备已连接"
description = "蓝牙或音频外设连接时提示。"
kind  = "alert"
level = "banner"

[disconnected]
label = "设备已断开"
description = "蓝牙或音频外设断开时提示。"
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

local function linear(byte)
  local s = byte / 255
  return s <= 0.04045 and s / 12.92 or ((s + 0.055) / 1.055) ^ 2.4
end

local function contrast_on_black(r, g, b)
  return 1 + 20 * (0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
end

local function guarded_accent(value)
  if type(value) ~= "string" or (#value ~= 7 and #value ~= 9) or not value:match("^#%x+$") then
    island.log.warn("accent 格式无效，使用默认强调色 #0A84FF")
    return "#0A84FF"
  end
  -- 与宿主一致，强调色取不透明 RGB，徽标底色单独使用 20% alpha。
  local r, g, b = value:match("^#(%x%x)(%x%x)(%x%x)")
  r, g, b = tonumber(r, 16), tonumber(g, 16), tonumber(b, 16)
  if contrast_on_black(r, g, b) >= 4.5 then return value:sub(1, 7) end

  local mid = (math.min(r, g, b) + math.max(r, g, b)) / 2
  local span = math.min(mid, 255 - mid)
  -- 固定 HSL 色相与饱和度：各通道到明度中点的距离随可用色度等比缩放。
  local function at_lightness(light)
    local scale = span > 0 and (255 - light) / span or 0
    local function lift(c) return math.floor(light + (c - mid) * scale + 0.5) end
    return lift(r), lift(g), lift(b)
  end
  local lo, hi = math.max(mid, math.ceil(0.58 * 255)), 255
  for _ = 1, 20 do
    local light = (lo + hi) / 2
    if contrast_on_black(at_lightness(light)) >= 4.5 then hi = light else lo = light end
  end
  return string.format("#%02X%02X%02X", at_lightness(hi))
end

local accent = guarded_accent(cfg.accent)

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
    local tone = battery <= 20 and "#FF9F0AFF" or green
    compact_trailing = battery_text(battery, tone)
    expanded_trailing = ui.hstack {
      spacing = 6, align = "center",
      ui.ring(math.min(1, math.max(0, battery / 100)), {
        color = tone, frame = { w = 22, h = 22 },
      }),
      battery_text(battery, white),
    }
  else
    compact_trailing = ui.text("已连接", { style = "label", color = green })
    expanded_trailing = ui.symbol("Check", { size = 20, color = green })
  end
  return {
    compact = {
      leading = compact_leading(dev.name, kind.symbol, accent),
      trailing = compact_trailing,
    },
    expanded = {
      size = "s",
      leading = badge(kind.symbol, accent, accent .. "33"),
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

island.preview(function(request)
  if request.kind ~= "alert" then return end
  local dev = { name = "蓝牙耳机", battery = 82 }
  if request.channel == "connected" then
    return { view = connected_view(dev, kinds.headphones), accent = accent }
  elseif request.channel == "disconnected" then
    return { view = disconnected_view(dev, kinds.headphones), accent = accent }
  end
end)

local function snapshot(settling_id)
  local rows, err = devices.list()
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
  if not have_baseline then
    for _, dev in ipairs(rows) do
      -- 仅有待结算的设备需要保留防抖窗前的状态。
      if dev.id ~= settling_id and not pending[dev.id] then
        known[dev.id] = dev.connected ~= false or nil
      end
    end
    have_baseline = true
  end
  return rows
end

local function settle(event)
  local id = event.id
  pending[id] = nil
  local rows = snapshot(id)
  if not rows then
    if not have_baseline and not pending[id] then known[id] = nil end
    return
  end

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

  if alerts[id] then
    alerts[id]:dismiss()
    alerts[id] = nil
  end
  if not online and not cfg.show_disconnected then return end
  local kind = kinds[dev.kind] or kinds.bluetooth
  alerts[id] = island.alert {
    id = (online and "device:on:" or "device:off:") .. id,
    channel = online and "connected" or "disconnected",
    accent = accent,
    view = online and connected_view(dev, kind) or disconnected_view(dev, kind),
    on_end = function() alerts[id] = nil end,
  }
end

snapshot()
local subscription = island.on("island.devices", function()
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

local watch, err = devices.watch()
if not watch then
  subscription:cancel()
  island.log.warn("订阅设备事件失败", err)
  return
end

island.on("settings", function(settings)
  cfg = settings
  accent = guarded_accent(settings.accent)
end)

island.on("unload", function()
  watch:cancel()
  for _, timer in pairs(pending) do timer:cancel() end
end)
