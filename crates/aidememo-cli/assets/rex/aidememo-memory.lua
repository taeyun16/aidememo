-- Executed by rex do --all. Emit metadata only, never screen, argv or environment.
local creator = "com.superlogical.terminal"
local next_scan
local function scan()
  next_scan = nil
  local sessions = rex.call("session.list")
  if not sessions then return end
  local panes = {}
  for _, s in ipairs(sessions.sessions or {}) do
    local data = rex.call("session.list_blocks", {session_id = s.session_id})
    for _, b in ipairs(data and data.blocks or {}) do
      if b.host_id == rex.args.host and b.creator_name == creator and b.window_id then
        local r = rex.block.call(creator, "process", {session_id = s.session_id, block_id = b.block_id})
        local fg = r and r.foreground
        if fg and fg.user_id == rex.args.uid and fg.cwd and fg.name ~= "aidememo" then
          local name = fg.name
          if name ~= "codex" and name ~= "claude" and name ~= "agy" then name = "other" end
          panes[b.block_id] = {session = s.session_id, window = b.window_id,
            cwd = fg.cwd, pid = fg.pid, program = name}
        end
      end
    end
  end
  print(rex.json.encode({panes = panes}))
end

local function changed()
  if not next_scan then next_scan = rex.after(0.4, scan) end
end
rex.on("terminal.process_changed", changed)
rex.on("block_closed", changed)
rex.on("window_created", changed)
-- Existing shells and reattached clients can miss process transitions.
rex.every(5, changed)
changed()
