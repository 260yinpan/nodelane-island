--[[
==IslandPlugin==
@id      pomodoro
@name    番茄钟
@version 0.1.0
@api     1
==/IslandPlugin==
==Settings==
minutes = 25
accent  = "#FF9F0A"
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
local ui, cfg = island.ui, island.settings
local total = cfg.minutes * 60

local function mmss(s) return string.format("%02d:%02d", math.floor(s / 60), s % 60) end

local act
act = island.activity {
  channel  = "timer",
  priority = 60,
  state = { left = total, paused = false },
  view = function(s)
    return {
      compact = {
        leading  = ui.symbol("Timer", { color = cfg.accent }),
        trailing = ui.text(mmss(s.left), { key = "left", style = "metric", transition = "numeric" }),
      },
      minimal  = ui.ring(1 - s.left / total, { color = cfg.accent }),
      expanded = {
        size     = "m",
        -- 同名同色图标与 key = "left" 的文本从锚点迁移进展开体，屏幕上不会出现两份
        leading  = ui.symbol("Timer", { size = 28, color = cfg.accent }),
        center   = ui.text(mmss(s.left), { key = "left", style = "kpi", transition = "numeric" }),
        bottom   = ui.hstack { spacing = 8,
          ui.progress(1 - s.left / total, { color = cfg.accent }),
          ui.button(ui.symbol(s.paused and "Play" or "Pause"), function()
            act:set { paused = not act.state.paused }
          end),
        },
      },
    }
  end,
}

local tick
tick = island.every(1000, function()
  local s = act.state
  if s.paused then return end
  if s.left <= 1 then
    tick:cancel(); act:finish()
    island.alert { channel = "done", duration = 4, view = function()
      return { expanded = { size = "s", center = ui.text("专注完成", { style = "title" }) } }
    end }
  else
    act:set { left = s.left - 1 }
  end
end)
