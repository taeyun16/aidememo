-- Executed by rex do --all. Emit metadata only, never screen, argv or environment.
local creator = "com.superlogical.terminal"
local next_scan
-- Require an unambiguous state owned by the current foreground process.
local function turn(session, block, fg)
  if fg.name ~= "codex" and fg.name ~= "claude" then return "unknown" end
  local ok, status = pcall(rex.block.call, creator, "program_status", {session_id=session,block_id=block})
  if not ok or not status or not status.records or #status.records == 0 then return "unknown" end
  local phase
  for _, record in ipairs(status.records) do
    local app = fg.name == "claude" and "claude-code" or "codex"
    if not record.owner or record.owner.pid ~= fg.pid or record.app ~= app then return "unknown" end
    local state = record.state
    if state == "done" then state = "idle" end
    if state ~= "idle" and state ~= "working" then return "unknown" end
    if phase and phase ~= state then return "unknown" end
    phase = state
  end
  return phase or "unknown"
end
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
            cwd = fg.cwd, pid = fg.pid, program = name, turn = turn(s.session_id,b.block_id,fg)}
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
rex.on("terminal.program_status_changed", changed)
rex.on("block_closed", changed)
rex.on("window_created", changed)
-- Existing shells and reattached clients can miss process transitions.
rex.every(5, changed)
changed()
