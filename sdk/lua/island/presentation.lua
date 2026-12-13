-- 只在 require 时执行。所有令牌和构造器都属于当前插件的 VM。
local ui = island.ui
local color = {
  background = "#000000", surface = "#FFFFFF1A",
  primary = "#FFFFFF", secondary = "#EBEBF5B8", tertiary = "#EBEBF58A",
  disabled = "#EBEBF547", icon_disabled = "#FFFFFF40",
  accent = "#0A84FF", positive = "#30D158", warning = "#FF9F0A", destructive = "#FF453A",
}
local gap = { title = 2, inline = 6, controls = 8, columns = 10 }
local size = { icon = 16, cover = 20, minimal = 22, control = 36, action = 38 }
local p = { color = color, gap = gap, size = size }

---@param icon IslandSymbolName
---@param tint IslandColor
---@param key? string
---@param background? IslandColor
---@return IslandView
function p.badge(icon, tint, key, background)
  -- 标准徽标底色取原色透明度的 20%，也可单独指定。
  if not background then
    local alpha = tonumber(tint:sub(8), 16) or 255
    background = tint:sub(1, 7) .. string.format("%02X", math.floor(alpha * 0.2 + 0.5))
  end
  return ui.symbol(icon, { key = key, color = tint, badge = background })
end

---@param title string
---@param subtitle? string
---@return IslandView
function p.titles(title, subtitle)
  local main = ui.text(title, { key = "title", style = "title", color = color.primary, transition = "blur" })
  if not subtitle then return main end
  return ui.vstack { spacing = gap.title, align = "start", main,
    ui.text(subtitle, { key = "sub", style = "subtitle", color = color.secondary, transition = "blur" }),
  }
end

---@param icon IslandSymbolName
---@param tint IslandColor
---@param value number
---@param side number
---@param glyph number
---@return IslandView
function p.dial(icon, tint, value, side, glyph)
  return ui.zstack {
    ui.ring(value, { key = "ring", color = tint, frame = { w = side, h = side } }),
    ui.symbol(icon, { key = "icon", size = glyph, color = tint }),
  }
end

---@class IslandAction
---@field key string
---@field label? string
---@field icon? IslandSymbolName
---@field size? number
---@field accent? IslandColor
---@field disabled? boolean
---@field on_click? fun()

---@param actions IslandAction[]
---@return IslandView
function p.actions(actions)
  assert(#actions >= 1 and #actions <= 3, "actions requires 1–3 columns")
  local row = { spacing = gap.columns }
  for i, a in ipairs(actions) do
    assert(type(a.key) == "string" and a.key ~= "", "action key required")
    assert((a.icon ~= nil) ~= (a.label ~= nil), "supply either icon or label")
    local child
    if a.icon then
      child = ui.symbol(a.icon, { size = a.size or size.icon, color = a.disabled and color.icon_disabled or color.primary })
    else
      child = ui.text(a.label, { color = a.disabled and color.disabled or color.primary, transition = "blur" })
    end
    local frame = { w = "fill", h = size.action }
    if a.disabled then
      assert(a.on_click == nil, "disabled action cannot have a callback")
      row[i] = ui.zstack { key = a.key, frame = frame, child }
    else
      row[i] = ui.button(child, a.on_click, { key = a.key, frame = frame, accent = a.accent })
    end
  end
  return ui.hstack(row)
end

local function timestamp(seconds)
  seconds = math.floor(seconds)
  local minutes = math.floor(seconds / 60)
  if minutes < 60 then return string.format("%d:%02d", minutes, seconds % 60) end
  -- 小时没有上限，避免 LuaJIT 用 %d 把极长的有限时长转成负整数。
  return string.format("%.0f:%02d:%02d", math.floor(minutes / 60), minutes % 60, seconds % 60)
end

---@param spec IslandTimelineSpec
---@return IslandView
function p.timeline(spec)
  local key, seek = spec.key, spec.on_seek
  local position, duration = spec.position, spec.duration
  assert(type(key) == "string" and key ~= "", "timeline key required")
  assert(type(duration) == "number" and duration > 0 and duration < math.huge, "positive finite duration required")
  assert(type(position) == "number" and math.abs(position) < math.huge, "finite position required")
  assert(seek == nil or type(seek) == "function", "on_seek must be a function")

  -- 轨道与时标共用越界修正后的秒数；只在显示时舍去小数。
  position = math.max(0, math.min(position, duration))
  local value, opts = position / duration, { key = key, color = spec.color }
  local bar = seek and ui.slider(value, function(v) seek(v * duration) end, opts)
      or ui.progress(value, opts)
  return ui.vstack { spacing = gap.controls, align = "start",
    bar,
    ui.hstack { spacing = gap.controls,
      ui.text(timestamp(position), { key = key .. ":pos", style = "caption", color = color.tertiary, transition = "numeric" }),
      ui.spacer(0),
      ui.text(timestamp(duration), { key = key .. ":dur", style = "caption", color = color.tertiary, transition = "blur" }),
    },
    spec.controls and ui.spacer(0),
    spec.controls,
  }
end

---@class IslandPresentationSpec
---@field size "s"|"m"|"l"
---@field icon IslandSymbolName
---@field color IslandColor
---@field background? IslandColor
---@field title string
---@field subtitle? string
---@field compact_title? boolean
---@field status? IslandView
---@field trailing? IslandView
---@field bottom? IslandView

---@param spec IslandPresentationSpec
---@return IslandViews
function p.alert(spec)
  local icon = ui.symbol(spec.icon, { key = "icon", size = size.icon, color = spec.color })
  local leading = icon
  if spec.compact_title then
    leading = ui.hstack { spacing = gap.inline, icon,
      ui.text(spec.title, { key = "title", color = color.primary, transition = "blur" }),
    }
  end
  return {
    compact = { leading = leading, trailing = spec.status },
    expanded = {
      size = assert(spec.size, "size required"),
      leading = p.badge(spec.icon, spec.color, "icon", spec.background),
      center = p.titles(spec.title, spec.subtitle),
      trailing = spec.trailing, bottom = spec.bottom,
    },
  }
end

---@param spec IslandPresentationSpec
---@return IslandViews
function p.activity(spec)
  local views = p.alert(spec)
  views.minimal = ui.symbol(spec.icon, { key = "icon", size = size.icon, color = spec.color })
  return views
end

return p
