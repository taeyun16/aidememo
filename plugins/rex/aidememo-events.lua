-- AideMemo event listener for Rex (`rex do ~/.config/rex/aidememo-events.lua --all`)
-- Listens for OSC 7501 status transitions and child exits from `aidememo`
-- panes across sessions, logging events and sending macOS desktop notifications.

local aidememo_blocks = {}

local function is_macos()
  if type(jit) == "table" and jit.os then
    return jit.os == "OSX"
  end
  if rex and rex.exec then
    local res = rex.exec({ "uname", "-s" })
    if res and res.ok and res.stdout then
      return string.match(res.stdout, "^Darwin") ~= nil
    end
  end
  return false
end

local ON_MACOS = is_macos()

local function sanitize_text(s)
  if type(s) ~= "string" then
    return ""
  end
  -- Strip control chars and normalize whitespace for logs/AppleScript strings.
  local cleaned = string.gsub(s, "[%c]", " ")
  cleaned = string.gsub(cleaned, "^%s*(.-)%s*$", "%1")
  return cleaned
end

local function escape_applescript(s)
  local clean = sanitize_text(s)
  clean = string.gsub(clean, "\\", "\\\\")
  clean = string.gsub(clean, '"', '\\"')
  return clean
end

local function notify(title, message, level)
  if rex and rex.log then
    rex.log(level or "info", string.format("%s: %s", sanitize_text(title), sanitize_text(message)))
  else
    print(string.format("[%s] %s: %s", level or "info", sanitize_text(title), sanitize_text(message)))
  end

  if ON_MACOS and rex and rex.exec then
    local script = string.format(
      'display notification "%s" with title "%s"',
      escape_applescript(message),
      escape_applescript(title)
    )
    rex.exec({ "osascript", "-e", script })
  end
end

rex.on("terminal.program_status_changed", function(ctx, ev)
  local rec = (ev and ev.record) or (ev and ev.payload and ev.payload.record)
  if type(rec) ~= "table" or rec.app ~= "aidememo" then
    return
  end

  local block_id = (ctx and ctx.block_id) or (ev and ev.block_id)
  if block_id then
    aidememo_blocks[block_id] = true
  end

  local state = rec.state or rec.status
  if state ~= "done" and state ~= "blocked" and state ~= "error" then
    return
  end

  local title = sanitize_text(rec.title)
  if title == "" then
    title = "AideMemo (" .. tostring(state) .. ")"
  else
    title = "AideMemo: " .. title .. " [" .. tostring(state) .. "]"
  end

  local parts = {}
  if rec.kind and rec.kind ~= "" then
    parts[#parts + 1] = "kind=" .. sanitize_text(rec.kind)
  end
  if rec.msg and rec.msg ~= "" then
    parts[#parts + 1] = sanitize_text(rec.msg)
  end
  if block_id then
    parts[#parts + 1] = "block=" .. tostring(block_id)
  end

  local level = "info"
  if state == "blocked" then
    level = "warn"
  elseif state == "error" then
    level = "error"
  end

  notify(title, table.concat(parts, " — "), level)
end)

rex.on("terminal.child_exited", function(ctx, ev)
  local block_id = (ctx and ctx.block_id) or (ev and ev.block_id)
  if not block_id or not aidememo_blocks[block_id] then
    return
  end
  aidememo_blocks[block_id] = nil

  local code = ev and ev.exit_code
  if code == nil or code == 0 then
    return
  end

  local detail = (ev and ev.error and ev.error ~= "" and ev.error)
    or ("exit status " .. tostring(code))
  notify(
    "AideMemo process exited",
    string.format("block=%s (%s)", tostring(block_id), sanitize_text(detail)),
    "error"
  )
end)
