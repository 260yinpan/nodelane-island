--[[
==IslandPlugin==
@id      pomodoro
@name    番茄钟
@version 0.1.0
@api     1
@icon    Timer
==/IslandPlugin==
==Settings==
[minutes]
type = "number"
label = "专注时长"
default = 25
min = 0
unit = "分钟"

[accent]
type = "color"
label = "番茄钟强调色"
default = "#FF9F0A"
==/Settings==
==Channels==
[timer]
label = "专注倒计时"
description = "显示本轮专注的剩余时长。"
kind     = "activity"
resident = "always"
[done]
label = "专注完成"
description = "一轮专注计时结束时提醒。"
kind  = "alert"
level = "banner"
==/Channels==
]]
local ui, cfg = island.ui, island.settings
local total = cfg.minutes * 60

local function mmss(s) return string.format("%02d:%02d", math.floor(s / 60), s % 60) end

local act
local function timer_views(s)
  local progress = total > 0 and 1 - s.left / total or 1
  return {
    compact = {
      leading  = ui.symbol("Timer", { color = cfg.accent }),
      trailing = ui.text(mmss(s.left), { key = "left", style = "metric", transition = "numeric" }),
    },
    minimal  = ui.ring(progress, { color = cfg.accent }),
    expanded = {
      size     = "m",
      -- 同名同色图标与 key = "left" 的文本从锚点迁移进展开体，屏幕上不会出现两份
      leading  = ui.symbol("Timer", { size = 28, color = cfg.accent }),
      center   = ui.text(mmss(s.left), { key = "left", style = "kpi", transition = "numeric" }),
      bottom   = ui.hstack { spacing = 8,
        ui.progress(progress, { color = cfg.accent }),
        ui.button(ui.symbol(s.paused and "Play" or "Pause"), function()
          act:set { paused = not act.state.paused }
        end),
      },
    },
  }
end

local function done_views()
  return {
    compact = { leading = ui.symbol("Timer"), trailing = ui.text("专注完成") },
    expanded = { size = "s", center = ui.text("专注完成", { style = "title" }) },
  }
end

local function preview(request)
  if request.kind == "activity" and request.channel == "timer" then
    return { view = timer_views { left = math.floor(total / 2), paused = false }, accent = cfg.accent }
  elseif request.kind == "alert" and request.channel == "done" then
    return { view = done_views(), accent = cfg.accent }
  end
end

island.preferences {
  preview = preview,
  mount = function(ctx)
    local p = island.prefs
    return {
      view = function()
        return p.page { tabs = {{
          id = "focus", title = "专注",
          children = {
            p.island_preview(preview { kind = "activity", channel = "timer" }),
            p.settings_section { title = "专注设置", keys = { "minutes", "accent" } },
          },
        }} }
      end,
    }
  end,
}

act = island.activity {
  channel  = "timer",
  priority = 60,
  state = { left = total, paused = false },
  view = timer_views,
}

local tick
tick = island.every(1000, function()
  local s = act.state
  if s.paused then return end
  if s.left <= 1 then
    tick:cancel(); act:finish()
    island.alert { channel = "done", duration = 4, view = done_views }
  else
    act:set { left = s.left - 1 }
  end
end)
