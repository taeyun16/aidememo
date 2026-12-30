-- AideMemo plugin for Rex (Lua 5.1, Rex >= 1.0.1)
-- Load from ~/.config/rex/init.lua via: require("aidememo")

local M = { version = "0.1.0" }
local TERMINAL_CREATOR = "com.superlogical.terminal"
local SHELL_FLAVOR = "com.superlogical.terminal.shell"
local BASE_FLAGS = {
  ["--store"] = { "keep", values = 1 },
  ["--project"] = { "keep", values = 1 },
  ["--backend"] = { "keep", values = 1 },
}

local function trust_flags(extra)
  local flags = {}
  for k, v in pairs(BASE_FLAGS) do flags[k] = v end
  for k, v in pairs(extra or {}) do flags[k] = v end
  return flags
end

-- Resume rules (OSC 7577; rule names under `resume.trust.` must not contain extra dots)
rex.set("resume.trust.aidememo_watch", {
  command = { "aidememo", "watch", rex.match.under("~") },
  flags = trust_flags({ ["--interval"] = { "keep", values = 1 }, ["-i"] = { "keep", values = 1 }, ["--search"] = { "keep", values = 1 } }),
})
rex.set("resume.trust.aidememo_serve", {
  command = { "aidememo", "mcp-serve" },
  flags = trust_flags({ ["--port"] = { "keep", values = 1 }, ["--bind"] = { "keep", values = 1 } }),
})
rex.set("resume.trust.aidememo_pending", {
  command = { "aidememo", "pending", "review" },
  flags = trust_flags(),
})

local function decode_json(text) return rex.json.decode(text) end

local function trim(s)
  if type(s) ~= "string" then return "" end
  return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function one_line(s, max_len)
  local cleaned = trim(string.gsub(tostring(s or ""), "%s+", " "))
  if max_len and #cleaned > max_len then return string.sub(cleaned, 1, max_len - 3) .. "..." end
  return cleaned
end

local function resolve_block_cwd(ctx)
  if not ctx or not ctx.block_id or ctx.server ~= nil then return nil end
  -- A full-screen agent may never emit a shell pwd notification.
  local params = { block_id = ctx.block_id, session_id = ctx.session_id }
  local ok, res = pcall(rex.block.call, TERMINAL_CREATOR, "process", params)
  local fg = ok and res and res.foreground
  if fg and type(fg.cwd) == "string" and fg.cwd:sub(1, 1) == "/" then return fg.cwd end
  ok, res = pcall(rex.block.call, TERMINAL_CREATOR, "pwd", params)
  if not ok or type(res) ~= "table" or type(res.pwd) ~= "string" then return nil end
  local path = string.match(res.pwd, "^file://[^/]*(/.*)$")
  if not path then return nil end
  return (string.gsub(path, "%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end))
end

local function run_aidememo(argv, ctx)
  local cmd = { M.binary or "aidememo" }
  for i = 1, #argv do cmd[#cmd + 1] = argv[i] end
  local opts = { env = { AIDEMEMO_REX_BIN = M.rex_binary } }
  local cwd = resolve_block_cwd(ctx)
  if cwd then opts.cwd = cwd end
  if ctx and ctx.block_id then opts.env.REX_BLOCK = tostring(ctx.block_id) end
  local res, err = rex.exec(cmd, opts)
  if not res then error("failed to run aidememo: " .. tostring(err), 0) end
  if not res.ok then
    local detail = trim(res.stderr)
    if detail == "" then detail = trim(res.stdout) end
    error("aidememo exited " .. tostring(res.code) .. ": " .. detail, 0)
  end
  return res.stdout
end

local function new_window(layout)
  local win, err = rex.session.new_window({ layout = layout })
  if err ~= nil then error(err, 0) end
  return win
end

local function open_command_window(cmd, cwd, keep_open)
  if cmd[1] == "aidememo" and M.binary then cmd[1] = M.binary end
  local options = { command = cmd }
  if cwd then options.cwd = cwd end
  if keep_open ~= false then options.exit = { on_completion = false } end
  return new_window(rex.layout.block({ flavor = SHELL_FLAVOR, options = options }))
end

local function empty_pick(title, msg, subtitle)
  rex.ui.pick({ title = title, items = { { id = "_empty", title = msg, subtitle = subtitle } } })
end

local function prompt_if_empty(value, opts)
  local text = trim(value)
  if text ~= "" then return text, nil end
  local input, why = rex.ui.input(opts)
  if not input then return nil, { cancelled = true, reason = why } end
  text = trim(input)
  if text == "" then return nil, { cancelled = true } end
  return text, nil
end

rex.action({
  name = "aidememo_search",
  title = "AideMemo: Search Memory…",
  description = "Search AideMemo facts and open the selected fact",
  category = "AideMemo",
  keywords = "aidememo search memory facts",
  args = { query = "string?", limit = "integer?" },
  run = function(ctx, args)
    local query, cancel = prompt_if_empty(args and args.query, {
      title = "AideMemo: Search Memory", placeholder = "Enter search query…", confirm = "Search",
    })
    if not query then return cancel end
    local hits, jerr = decode_json(run_aidememo({ "--json", "search", query, "-l", tostring((args and args.limit) or 15) }, ctx))
    if not hits then error("could not parse aidememo search JSON: " .. tostring(jerr), 0) end
    if #hits == 0 then
      empty_pick('AideMemo: No hits for "' .. query .. '"', "No matching facts found", "Try broader keywords or add a fact with AideMemo: Remember Fact…")
      return { query = query, count = 0 }
    end
    local items = {}
    for i = 1, #hits do
      local h = hits[i]
      local entities = (type(h.entity_names) == "table" and #h.entity_names > 0) and (" | " .. table.concat(h.entity_names, ", ")) or ""
      items[#items + 1] = {
        id = tostring(h.fact_id or i),
        title = one_line(h.content, 80),
        subtitle = string.format("[%s]%s", tostring(h.fact_type or "fact"), entities),
        detail = type(h.score) == "number" and string.format("%.2f", h.score) or "",
      }
    end
    local chosen, why = rex.ui.pick({ title = "AideMemo Hits (" .. tostring(#hits) .. ")", placeholder = "Select a fact to inspect…", items = items })
    if not chosen or chosen == "_empty" then return { query = query, count = #hits, cancelled = true, reason = why } end
    local win = open_command_window({ "aidememo", "fact", "get", chosen }, resolve_block_cwd(ctx), true)
    return { fact_id = chosen, window_id = win and win.window_id }
  end,
})

local function share_info(ctx)
  return decode_json(run_aidememo({"--json", "rex", "share", "status"}, ctx))
end

local function selected_project(data, source)
  for _, name in ipairs(data.projects or {}) do
    if name == source then return true end
  end
  return false
end

rex.action({
  name = "aidememo_remember",
  title = "AideMemo: Remember Fact…",
  description = "Record a durable fact into AideMemo",
  category = "AideMemo",
  keywords = "aidememo remember fact add decision lesson",
  args = { fact_type = "string?", content = "string?", local_only = "boolean?" },
  run = function(ctx, args)
    local fact_type = trim(args and args.fact_type)
    if fact_type == "" then
      local picked, why = rex.ui.pick({
        title = "AideMemo: Choose Fact Type",
        items = {
          { id = "decision", title = "decision", subtitle = "Architectural or implementation choice" },
          { id = "lesson", title = "lesson", subtitle = "Takeaway or debugging insight" },
          { id = "error", title = "error", subtitle = "Failure mode and root cause" },
          { id = "convention", title = "convention", subtitle = "Project standard or rule" },
          { id = "preference", title = "preference", subtitle = "Workflow or style preference" },
          { id = "note", title = "note", subtitle = "General durable note" },
        },
      })
      if not picked then return { cancelled = true, reason = why } end
      fact_type = picked
    end
    local content, cancel = prompt_if_empty(args and args.content, {
      title = "AideMemo: Remember (" .. fact_type .. ")", placeholder = "What should AideMemo remember?", confirm = "Save Fact",
    })
    if not content then return cancel end
    local cmd = { "--json", "fact", "add", content, "--type", fact_type }
    local local_only = args and args.local_only
    if trim(args and args.content) == "" and not local_only then
      local share = share_info(ctx)
      if share.selected then
        local choice = rex.ui.pick({title="Save to " .. share.current_project, items={
          {id="normal", title="Use project settings", subtitle="Eligible memories sync when connected"},
          {id="local", title="Keep on this Mac", subtitle="Exclude this new fact from project sharing"},
        }})
        if not choice then return {cancelled=true} end
        local_only = choice == "local"
        cmd[#cmd+1] = "--source-id"
        cmd[#cmd+1] = share.current_project
      end
    end
    if local_only then
      cmd[#cmd+1] = "--tags"
      cmd[#cmd+1] = "local-only"
    end
    local added = decode_json(run_aidememo(cmd, ctx))
    if local_only then
      local fact = decode_json(run_aidememo({"--json","fact","get",added.id}, ctx))
      local verified = false
      for _, tag in ipairs(fact.tags or {}) do
        if tag == "local-only" then verified = true end
      end
      if not verified then error("Existing fact does not have the local-only tag", 0) end
    end
    return { ok = true, fact_type = fact_type, fact_id = added and added.id or nil }
  end,
})

rex.action({
  name = "aidememo_handoff_board",
  title = "AideMemo: Handoff Board…",
  description = "Browse active and returned handoffs and open one in a new tab",
  category = "AideMemo",
  keywords = "aidememo handoff board assignments",
  run = function(ctx, _args)
    local board, jerr = decode_json(run_aidememo({ "--json", "handoff", "board", "--include-completed" }, ctx))
    if not board then error("could not parse aidememo handoff board JSON: " .. tostring(jerr), 0) end
    local lanes = board.lanes or {}
    local title = string.format("Handoff Board (ready:%d  in_progress:%d  attention:%d  returned:%d)",
      lanes.ready or 0, lanes.in_progress or 0, lanes.attention or 0, lanes.returned or 0)
    local assignments = board.assignments or {}
    if #assignments == 0 then
      empty_pick(title, "No handoffs recorded", "Dispatch one with `aidememo handoff send <actor> <session>`")
      return { count = 0 }
    end
    local items = {}
    for i = 1, #assignments do
      local item = assignments[i]
      local a = item.assignment or {}
      items[#items + 1] = {
        id = tostring(a.handoff_id),
        title = string.format("[%s] %s -> %s | %s", tostring(item.lane or a.status or "unknown"), tostring(a.from_actor or "?"), tostring(a.to_actor or "?"), one_line(a.focus or a.handoff_id or "(no focus)", 64)),
        subtitle = string.format("%s  session=%s  next=%s", tostring(a.handoff_id), tostring(a.session_id or "-"), tostring(item.next_action or "-")),
        detail = item.stale and "stale" or tostring(a.outcome or a.status or ""),
      }
    end
    local chosen, why = rex.ui.pick({ title = title, placeholder = "Select a handoff to inspect…", items = items })
    if not chosen or chosen == "_empty" then return { count = #assignments, cancelled = true, reason = why } end
    local win = open_command_window({ "aidememo", "handoff", "show", chosen }, resolve_block_cwd(ctx), true)
    return { handoff_id = chosen, window_id = win and win.window_id }
  end,
})

rex.action({
  name = "aidememo_session_canvas",
  title = "AideMemo: Open Session Canvas",
  description = "Open a new tab running `aidememo session canvas`",
  category = "AideMemo",
  keywords = "aidememo session canvas graph mermaid",
  args = { session = "string?" },
  run = function(ctx, args)
    local cmd = { "aidememo", "session", "canvas" }
    local session = trim(args and args.session)
    if session ~= "" then cmd[#cmd + 1] = session end
    local win = open_command_window(cmd, resolve_block_cwd(ctx), true)
    return { window_id = win and win.window_id }
  end,
})

rex.action({
  name = "aidememo_workspace",
  title = "AideMemo: Agent + Memory Split",
  description = "Open a 65/35 horizontal split with a shell on the left and AideMemo memory on the right",
  category = "AideMemo",
  keywords = "aidememo workspace split layout canvas board",
  args = { ratio = "number?" },
  run = function(ctx, args)
    local cwd = resolve_block_cwd(ctx)
    local right_opts = {
      command = { "sh", "-lc", 'if [ -n "${AIDEMEMO_SESSION_ID:-}" ]; then aidememo session canvas; else aidememo handoff board --include-completed; fi' },
      exit = { on_completion = false },
      cwd = cwd,
    }
    local win = new_window(rex.layout.horizontal(
      (args and args.ratio) or 0.65,
      rex.layout.block({ flavor = SHELL_FLAVOR, options = cwd and { cwd = cwd } or {} }),
      rex.layout.block({ flavor = SHELL_FLAVOR, options = right_opts })
    ))
    return { window_id = win and win.window_id }
  end,
})

rex.action({
  name = "aidememo_tab_link",
  title = "AideMemo: Link / Unlink Tab…",
  description = "Link another Rex Tab's memory scope or unlink existing Tab links",
  category = "AideMemo",
  keywords = "aidememo rex tab link unlink scope",
  run = function(ctx, _args)
    local data, jerr = decode_json(run_aidememo({ "--json", "rex", "tabs" }, ctx))
    if not data then error("could not parse aidememo rex tabs JSON: " .. tostring(jerr), 0) end
    local items, tabs = {}, data.tabs or {}
    local has_links = false
    for i = 1, #tabs do
      local t = tabs[i]
      if t.active and type(t.linked_sources) == "table" and #t.linked_sources > 0 then has_links = true end
      if not t.active then
        local tab_label = (type(t.label) == "string" and trim(t.label) ~= "" and t.label) or tostring(t.window_id)
        local sess_label = (type(t.rex_session_label) == "string" and trim(t.rex_session_label) ~= "" and t.rex_session_label) or tostring(t.rex_session_id or "-")
        items[#items + 1] = {
          id = tostring(t.window_id),
          title = string.format("[%s] %s", sess_label, tab_label),
          subtitle = string.format("%s  panes=%s  source=%s", tostring(t.window_id), tostring(t.pane_count or 0), tostring(t.source_id or "-")),
          detail = (type(t.linked_sources) == "table" and #t.linked_sources > 0) and ("linked:" .. tostring(#t.linked_sources)) or "",
        }
      end
    end
    if has_links then
      table.insert(items, 1, { id = "_unlink_all", title = "Unlink all linked Tabs", subtitle = "Run `aidememo rex unlink --all`" })
    end
    if #items == 0 then
      empty_pick("AideMemo: Tab Links", "No other Tabs found", "Open another Tab in Rex to link memory scopes")
      return { count = 0 }
    end
    local chosen, why = rex.ui.pick({ title = "AideMemo: Link or Unlink Tab", placeholder = "Select a Tab to link…", items = items })
    if not chosen or chosen == "_empty" then return { cancelled = true, reason = why } end
    if chosen == "_unlink_all" then
      local out = decode_json(run_aidememo({ "--json", "rex", "unlink", "--all" }, ctx))
      return { ok = true, unlinked = true, result = out }
    end
    local out = decode_json(run_aidememo({ "--json", "rex", "link", chosen }, ctx))
    return { ok = true, linked = chosen, result = out }
  end,
})

rex.action({
  name = "aidememo_hosts",
  title = "AideMemo: Rex Hosts & Cluster…",
  description = "Inspect Rex cluster role, hosts, tabs, or sync from Primary",
  category = "AideMemo",
  keywords = "aidememo rex hosts cluster primary client sync tabs",
  run = function(ctx, _args)
    local data, jerr = decode_json(run_aidememo({ "--json", "rex", "hosts" }, ctx))
    if not data then error("could not parse aidememo rex hosts JSON: " .. tostring(jerr), 0) end
    local items = {}
    if data.role == "client" then
      items[#items + 1] = { id = "_sync", title = "Sync entire store both ways…", subtitle = tostring(data.primary_url or "client mode") }
    end
    items[#items + 1] = { id = "_probe", title = "Probe host resources (CPU / RAM)", subtitle = "Run `aidememo rex hosts --probe` in a new tab" }
    items[#items + 1] = { id = "_sessions", title = "Show Rex Sessions", subtitle = "Run `aidememo rex sessions` in a new tab" }
    items[#items + 1] = { id = "_tabs", title = "Show Rex Tabs & Scopes", subtitle = "Open `aidememo rex tabs` in a new tab" }
    local hosts = data.hosts or {}
    for i = 1, #hosts do
      local h = hosts[i]
      local hinfo = type(h.host) == "table" and h.host or h
      local hid = tostring(hinfo.host_id or hinfo.id or i)
      local endpoint = hinfo.address or hinfo.host or (type(hinfo.endpoints) == "table" and hinfo.endpoints[1]) or "-"
      items[#items + 1] = {
        id = "_host:" .. hid,
        title = tostring(hinfo.name or hinfo.label or hid),
        subtitle = string.format("id=%s  addr=%s", hid, tostring(endpoint)),
        detail = (h.is_local or h["local"]) and "local" or "peer",
      }
    end
    local title = string.format("Rex Cluster (role=%s, topology=%s)", tostring(data.role or "local"), tostring(data.recommended_topology or "local"))
    local chosen, why = rex.ui.pick({ title = title, placeholder = "Select an action or inspect host…", items = items })
    if not chosen then return { cancelled = true, reason = why } end
    if chosen == "_sync" then
      local consent = rex.ui.pick({title="Exchange the entire store?", items={
        {id="cancel", title="Cancel"}, {id="full",title="Push and pull all sources",subtitle="Project sharing filters do not apply"}
      }})
      if consent ~= "full" then return {cancelled=true} end
      return { ok = true, synced = decode_json(run_aidememo({ "--json", "rex", "sync" }, ctx)) }
    elseif chosen == "_probe" then
      local win = open_command_window({ "aidememo", "rex", "hosts", "--probe" }, resolve_block_cwd(ctx), true)
      return { window_id = win and win.window_id }
    elseif chosen == "_sessions" then
      local win = open_command_window({ "aidememo", "rex", "sessions" }, resolve_block_cwd(ctx), true)
      return { window_id = win and win.window_id }
    elseif chosen == "_tabs" then
      local win = open_command_window({ "aidememo", "rex", "tabs" }, resolve_block_cwd(ctx), true)
      return { window_id = win and win.window_id }
    end
    return { selected = chosen, role = data.role }
  end,
})

-- Keep all approvals tied to the selected pane. JSON queries never show a
-- picker or change state, even if the terminal is currently running a tool.
local function require_local_pane(ctx)
  if not ctx or not ctx.block_id or ctx.server ~= nil or not resolve_block_cwd(ctx) then
    error("Choose a local terminal with a known working directory", 0)
  end
end

local function share_summary(data)
  if not data.configured then return "Local only", "Project sharing is not configured" end
  local when = type(data.age_seconds) == "number" and
    ("Last exchange " .. tostring(data.age_seconds) .. "s ago") or "Waiting for first exchange"
  local state = "Local only"
  if data.paused then state = "Sharing paused"
  elseif data.selected then
    if not data.running then state = "Sharing service stopped"
    elseif not data.recent_exchange then state = "Waiting for peer"
    elseif not data.matched then state = "Local only · peer has not selected this project"
    else state = "Shared · " .. data.current_project end
  end
  local scope = type(data.current_project) == "string" and data.current_project or "unscoped"
  return state, scope .. " · " .. data.role .. " · " .. when
end

local function share_picker(ctx, args)
  require_local_pane(ctx)
  local data = share_info(ctx)
  if args and args.json then return data end
  if not data.configured then
    empty_pick("AideMemo: Project Sharing", "Local only", "Run aidememo rex share setup on both machines")
    return {configured=false}
  end
  local state, detail = share_summary(data)
  local items = {
    {id="refresh", title=state, subtitle=detail},
    {id="projects", title="Selected here · " .. table.concat(data.projects, ", "),
     subtitle="Last matched · " .. table.concat(data.last_projects or {}, ", ")},
    {id="policy", title="Decisions, lessons and conventions",
     subtitle=data.last_include_notes and "Also sharing notes, claims, patterns and errors" or "Other types stay local"},
  }
  if not data.paused and data.role == "client" then
    items[#items+1] = {id="sync", title="Sync selected projects now", subtitle="Exchange matching projects with the primary"}
  end
  items[#items+1] = {id="toggle", title=data.paused and "Resume project sharing…" or "Pause project sharing…",
    subtitle="Applies to all selected projects on this Mac"}
  local action = rex.ui.pick({title="AideMemo: Project Sharing", items=items})
  if action == "toggle" then
    local op = data.paused and "resume" or "pause"
    local confirm = rex.ui.pick({title="Change sharing on this Mac?", items={
      {id="cancel", title="Cancel"},
      {id=op, title=data.paused and "Resume sharing" or "Pause sharing", subtitle=table.concat(data.projects, ", ")}
    }})
    if confirm ~= op then return {cancelled=true} end
    data = decode_json(run_aidememo({"--json","rex","share",op},ctx))
    empty_pick("AideMemo: Project Sharing", data.paused and "Sharing paused" or "Sharing resumed",
      "Local memory stays available")
  elseif action == "sync" then
    local ok, result = pcall(run_aidememo, {"--json","rex","share","sync"}, ctx)
    if not ok then
      empty_pick("AideMemo: Project Sharing", "Sync unavailable", "Check the Rex forward and sharing status on both machines")
      return {ok=false}
    end
    data = decode_json(result)
    empty_pick("AideMemo: Project Sharing", "Exchange complete",
      string.format("Sent %d · received %d", data.sent, data.accepted))
  end
  return data
end

rex.action({
  name="aidememo_project_share", title="AideMemo: Project Sharing…",
  description="Check the current project's peer connection, pause or resume sharing",
  category="AideMemo", keywords="aidememo project sync share primary client offline",
  args={json="boolean?"}, run=share_picker,
})

local function review_picker(ctx, args)
  require_local_pane(ctx)
  local pending = decode_json(run_aidememo({"--json","rex","memory","pending"},ctx))
  if args and args.json then return {count=#pending} end
  if #pending == 0 then
    empty_pick("AideMemo: Review Memory", "No pending suggestions", "This pane's memory scope is up to date")
    return {count=0}
  end
  local items, by_id = {}, {}
  for _, entry in ipairs(pending) do
    by_id[entry.id] = entry
    items[#items+1] = {id=entry.id, title=entry.summary, subtitle=entry.source_id .. " · " .. entry.fact_type}
  end
  local selected = rex.ui.pick({title="AideMemo: Review Memory", items=items})
  local entry = selected and by_id[selected]
  if not entry then return {cancelled=true} end
  local share = share_info(ctx)
  local choices = {
    {id="cancel",title="Keep pending",subtitle=entry.summary},
    {id="approve",title="Save to " .. entry.source_id,subtitle=entry.summary},
  }
  if selected_project(share, entry.source_id) then
    choices[2].subtitle = "Eligible memories sync when connected"
    choices[#choices+1] = {id="local",title="Keep on this Mac",subtitle="Exclude this new fact from project sharing"}
  end
  choices[#choices+1] = {id="discard",title="Discard suggestion",subtitle="No fact will be saved"}
  local action = rex.ui.pick({title="Review · " .. entry.source_id,items=choices})
  if action ~= "approve" and action ~= "discard" and action ~= "local" then return {cancelled=true} end
  local cmd = {"--json","rex","memory",action,selected}
  if action == "local" then cmd = {"--json","rex","memory","approve","--local-only",selected} end
  local result = decode_json(run_aidememo(cmd,ctx))
  empty_pick("AideMemo: Review Memory",action == "discard" and "Suggestion discarded" or "Memory saved",entry.source_id)
  return result
end

rex.action({
  name="aidememo_review_memory", title="AideMemo: Review Memory…",
  description="Approve or discard suggestions for this pane",
  category="AideMemo", keywords="aidememo review pending save approve", args={json="boolean?"}, run=review_picker,
})

-- Read the actual pane context even when an agent has no MCP or startup hook.
rex.action({
  name = "aidememo_pane_context",
  title = "AideMemo: View Pane Memory",
  description = "Show scoped memory and pending handoffs without typing into the pane",
  category = "AideMemo",
  keywords = "aidememo context memory pane",
  args = { json = "boolean?" },
  run = function(ctx, args)
    require_local_pane(ctx)
    local data = decode_json(run_aidememo({ "--json", "rex", "memory", "context" }, ctx))
    if args and args.json then return data end
    local items = {}
    for _, f in ipairs(data.recent_facts or {}) do
      items[#items+1] = {id=f.id, title=f.preview, subtitle=f.fact_type}
    end
    for _, h in ipairs(data.pending_handoffs or {}) do
      items[#items+1] = {id=h.handoff_id, title=h.focus, subtitle="Handoff to " .. h.to_actor}
    end
    if #items == 0 then
      items[1] = {id="empty", title="No recent facts or pending handoffs"}
    end
    local ok, share = pcall(share_info,ctx)
    if ok and share.configured then
      local title, subtitle = share_summary(share)
      items[#items+1] = {id="_share",title=title,subtitle=subtitle}
    end
    local available, pending = pcall(function()
      return decode_json(run_aidememo({"--json","rex","memory","pending"},ctx))
    end)
    if available and #pending > 0 then
      items[#items+1] = {id="_review",title="Review pending suggestions (" .. #pending .. ")"}
    end
    local pick = rex.ui.pick({title="AideMemo: " .. (data.scope.read_source_id or "Pane Memory"), items=items})
    if pick == "_share" then return share_picker(ctx) end
    if pick == "_review" then return review_picker(ctx) end
    return {ok=true, cache_hit=data.memory_cache_hit}
  end,
})

rex.action({
  name = "aidememo_prime_pane",
  title = "AideMemo: Prime Current Agent Pane",
  description = "Send a one-line prompt to the active agent pane so it loads AideMemo tab scope and pending handoffs",
  category = "AideMemo",
  keywords = "aidememo prime bootstrap agent pane session-start context",
  run = function(ctx, _args)
    if not ctx or not ctx.block_id then
      error("aidememo_prime_pane requires an active Rex terminal block", 0)
    end
    local msg = "Run `aidememo rex session-start` (or call `aidememo_context` and `aidememo_handoff_inbox`) to load this Rex tab's AideMemo memory scope and pending handoffs."
    run_aidememo({ "rex", "wake", "--block", tostring(ctx.block_id), "--message", msg }, ctx)
    return { ok = true, block_id = tostring(ctx.block_id) }
  end,
})

return M
