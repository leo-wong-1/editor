-- TODO: keyword in a comment
local M = {}
local LIMIT <const> = 0x1F

--[[ a block
comment ]]
---@param name string
function M.greet(name, ...)
  local parts = { "hello", name, n = select("#", ...) }
  for index, part in ipairs(parts) do
    if index % 2 == 0 and part ~= nil then
      parts[index] = part:upper() .. "!"
    elseif not part then
      goto continue
    end
    ::continue::
  end
  return table.concat(parts, " "), [[long
string]], 1.5e-3
end

setmetatable(M, { __index = function(_, key) return key end })
while LIMIT > #M do break end
return M
