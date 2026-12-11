--[[
==IslandPlugin==
@id      lua-c-add
@name    Lua C 加法示例
@version 0.1.0
@api     1
==/IslandPlugin==
]]
local add = require "add"
local result = tostring(add(19, 23))
island.activity {
  view = function()
    return { compact = { trailing = island.ui.text(result, { style = "metric" }) } }
  end,
}
