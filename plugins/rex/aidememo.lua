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
  if max_len and #cleaned > max_len then
    local cut = max_len - 3
    while cut > 0 and cleaned:byte(cut + 1) >= 128 and cleaned:byte(cut + 1) < 192 do cut = cut - 1 end
    return cleaned:sub(1,cut) .. "..."
  end
  return cleaned
end

local function empty_pick(title, msg, subtitle)
  rex.ui.pick({ title = title, items = { { id = "_empty", title = msg, subtitle = subtitle } } })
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

local function absolute_path(value)
  if type(value) == "string" and value:sub(1,1) == "/" and not value:find("%z") then return value end
end

local function pane_cwd(ctx)
  if not ctx.block_id or not ctx.session_id then return end
  local params = { block_id = ctx.block_id, session_id = ctx.session_id }
  local ok, res = pcall(rex.block.call, TERMINAL_CREATOR, "process", params)
  local fg = ok and res and res.foreground
  local cwd = fg and absolute_path(fg.cwd)
  if cwd then return cwd end
  ok, res = pcall(rex.block.call, TERMINAL_CREATOR, "pwd", params)
  if not ok or not res or type(res.pwd) ~= "string" then return end
  if absolute_path(res.pwd) then return res.pwd end
  local path = res.pwd:match("^file://[^/]*(/.*)$")
  if path then
    return absolute_path((path:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end)))
  end
end

local function rex_json(argv)
  local cmd = {M.rex_binary or "rex", "--autostart=false"}
  for _, value in ipairs(argv) do cmd[#cmd+1] = value end
  -- block call always emits JSON and rejects the --json flag.
  if argv[1] ~= "block" or argv[2] ~= "call" then cmd[#cmd+1] = "--json" end
  local result = rex.exec(cmd)
  if result and result.ok then return decode_json(result.stdout) end
end

-- A palette invocation may have no session attachment. A short-lived Rex CLI
-- can inspect local terminals across sessions without reading their screens.
local list_panes = [[
local out = {}
local host = rex.call("server.status").host_id
for _, s in ipairs(rex.call("session.list").sessions or {}) do
  local data = rex.call("session.list_blocks", {session_id=s.session_id})
  for _, b in ipairs(data and data.blocks or {}) do
    if b.host_id == host and b.creator_name == "com.superlogical.terminal" and b.window_id then
      local p = rex.block.call(b.creator_name, "process", {session_id=s.session_id,block_id=b.block_id})
      local fg = p and p.foreground
      if fg and fg.cwd then
        out[#out+1] = {session_id=s.session_id,block_id=b.block_id,cwd=fg.cwd,
          session=s.label,program=fg.name}
      end
    end
  end
end
return out
]]

local function resolve_pane(ctx, interactive)
  local cwd = pane_cwd(ctx)
  if cwd then return {block_id=ctx.block_id,session_id=ctx.session_id,cwd=cwd} end
  -- Recover an exact target even if the action stream isn't attached to it.
  local panes = rex_json({"do","--all","-e",list_panes}) or {}
  local choices, targets = {}, {}
  for _, pane in ipairs(panes) do
    if absolute_path(pane.cwd) and (not ctx.session_id or ctx.session_id == pane.session_id) then
      if ctx.block_id == pane.block_id then return pane end
      targets[pane.block_id] = pane
      choices[#choices+1] = {id=pane.block_id,
        title=(pane.session or pane.session_id) .. " · " .. (pane.program or "terminal"),
        subtitle=pane.cwd,detail=pane.block_id:sub(-6)}
    end
  end
  if not interactive then error("No terminal target. Pass -s SESSION -b BLOCK to rex do.", 0) end
  if #choices == 0 then
    empty_pick("AideMemo", "No running terminal found", "Open a local terminal in the project and try again")
    return
  end
  local pick = rex.ui.pick({title="AideMemo: Choose a terminal",placeholder="Search by project or agent…",items=choices})
  local selected = targets[pick]
  if not selected then return end
  -- The picker may have stayed open across a pane exit or directory change.
  local current = rex_json({"block","call","-s",selected.session_id,"-b",selected.block_id,"process"})
  if not current or not current.foreground or current.foreground.cwd ~= selected.cwd then
    empty_pick("AideMemo", "Terminal changed", "Select the terminal again")
    return
  end
  return selected
end

-- Desktop clients run the palette on the client machine. Only forward fixed,
-- read-only JSON actions to a configured Rex peer that owns the exact block.
local function remote_view(name,ctx,args)
  local readonly = name == "aidememo_pane_context" or name == "aidememo_project_share"
    or name == "aidememo_review_memory"
  local data
  if readonly and ctx.block_id and ctx.session_id then
    local peers = rex_json({"hosts"})
    for _, item in ipairs(peers and peers.hosts or {}) do
      local host = item.host or {}
      if host.label == ctx.server then
        data = rex_json({"-S",host.label,"do","-s",ctx.session_id,"-b",ctx.block_id,name,"json=true"})
        break
      end
    end
  end
  if args and args.json then
    if not data then error("Cannot read the selected remote terminal. Check the Rex host and session.",0) end
    return data
  end
  if not data then
    empty_pick("AideMemo · Remote terminal", "Run this action on the owning Mac",
      "In that terminal use aidememo rex memory context or aidememo rex share status")
    return {cancelled=true}
  end
  local items = {}
  if name == "aidememo_pane_context" then
    for _, f in ipairs(data.recent_facts or {}) do
      items[#items+1] = {id=f.id,title=f.preview,subtitle=f.fact_type}
    end
    for _, h in ipairs(data.pending_handoffs or {}) do
      items[#items+1] = {id=h.handoff_id,title=h.focus,subtitle="Handoff to " .. h.to_actor}
    end
  elseif name == "aidememo_review_memory" then
    items[1] = {id="count",title=tostring(data.count) .. " pending suggestions",subtitle="Review on the owning Mac"}
  else
    local title, subtitle = share_summary(data)
    items[1] = {id="status",title=title,subtitle=subtitle}
  end
  if #items == 0 then items[1] = {id="empty",title="No recent facts or pending handoffs"} end
  rex.ui.pick({title="AideMemo · " .. ctx.server .. " · Read only",items=items})
  return {ok=true,remote=true}
end

local function pane_action(spec)
  local run = spec.run
  spec.run = function(ctx,args)
    ctx = ctx or {}
    if ctx.server ~= nil and ctx.server ~= "" then return remote_view(spec.name,ctx,args) end
    local interactive = (ctx.origin == "palette" or ctx.origin == "key") and not (args and args.json)
    local pane = resolve_pane(ctx,interactive)
    if not pane then return {cancelled=true} end
    return run(pane,args)
  end
  rex.action(spec)
end

local function run_aidememo(argv, ctx)
  local cmd = { M.binary or "aidememo" }
  for i = 1, #argv do cmd[#cmd + 1] = argv[i] end
  local opts = {cwd=ctx.cwd, env={AIDEMEMO_REX_BIN=M.rex_binary, REX_BLOCK=ctx.block_id}}
  local res, err = rex.exec(cmd, opts)
  if not res then error("failed to run aidememo: " .. tostring(err), 0) end
  if not res.ok then
    local detail = trim(res.stderr)
    if detail == "" then detail = trim(res.stdout) end
    error("aidememo exited " .. tostring(res.code) .. ": " .. detail, 0)
  end
  return res.stdout
end

local function new_window(ctx, layout)
  local win, err = rex.session.new_window({ session_id=ctx.session_id, layout=layout })
  if err ~= nil then error(err, 0) end
  return win
end

local function open_command_window(cmd, ctx, keep_open)
  if cmd[1] == "aidememo" and M.binary then cmd[1] = M.binary end
  local options = { command = cmd }
  options.cwd = ctx.cwd
  if keep_open ~= false then options.exit = { on_completion = false } end
  return new_window(ctx, rex.layout.block({ flavor = SHELL_FLAVOR, options = options }))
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

pane_action({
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
    local items, sources = {}, {}
    for i = 1, #hits do
      local h = hits[i]
      sources[tostring(h.fact_id)] = trim(h.source_id)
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
    local cmd = {"aidememo", "fact", "get", chosen}
    if sources[chosen] and sources[chosen] ~= "" then
      cmd[#cmd+1] = "--source-id"
      cmd[#cmd+1] = sources[chosen]
    end
    local win = open_command_window(cmd, ctx, true)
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

pane_action({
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

pane_action({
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
    local win = open_command_window({ "aidememo", "handoff", "show", chosen }, ctx, true)
    return { handoff_id = chosen, window_id = win and win.window_id }
  end,
})

-- A new tab has a new Rex namespace. Resolve the canvas in the original pane.
local function canvas_command(ctx, session, choose)
  local data = decode_json(run_aidememo({"--json","rex","memory","context"},ctx))
  local scope = data.scope or {}
  if session == "" then session = trim(scope.session_id) end
  if session == "" and choose then
    local sessions = decode_json(run_aidememo({"--json","session","list"},ctx))
    local items = {}
    for _, saved in ipairs(sessions) do
      items[#items+1] = {id=saved.name,title=saved.name,subtitle=tostring(saved.fact_count) .. " facts"}
    end
    if #items == 0 then
      empty_pick("AideMemo: Session Canvas", "No tracked session in this scope", "Run aidememo session new TOPIC first")
      return
    end
    session = rex.ui.pick({title="AideMemo: Choose a tracked session",items=items})
  end
  if not session or session == "" then return end
  local cmd = {M.binary or "aidememo", "session", "canvas", session}
  if trim(scope.read_source_id) ~= "" then
    cmd[#cmd+1] = "--source-id"
    cmd[#cmd+1] = scope.read_source_id
  end
  return cmd
end

pane_action({
  name = "aidememo_session_canvas",
  title = "AideMemo: Open Session Canvas",
  description = "Open a new tab running `aidememo session canvas`",
  category = "AideMemo",
  keywords = "aidememo session canvas graph mermaid",
  args = { session = "string?" },
  run = function(ctx, args)
    local cmd = canvas_command(ctx, trim(args and args.session), true)
    if not cmd then return {cancelled=true} end
    local win = open_command_window(cmd, ctx, true)
    return { window_id = win and win.window_id }
  end,
})

pane_action({
  name = "aidememo_workspace",
  title = "AideMemo: Agent + Memory Split",
  description = "Open a 65/35 horizontal split with a shell on the left and AideMemo memory on the right",
  category = "AideMemo",
  keywords = "aidememo workspace split layout canvas board",
  args = { ratio = "number?" },
  run = function(ctx, args)
    local cwd = ctx.cwd
    local right_opts = {
      command = canvas_command(ctx, "", false)
        or {M.binary or "aidememo", "handoff", "board", "--include-completed"},
      exit = { on_completion = false },
      cwd = cwd,
    }
    local win = new_window(ctx, rex.layout.horizontal(
      (args and args.ratio) or 0.65,
      rex.layout.block({ flavor = SHELL_FLAVOR, options = cwd and { cwd = cwd } or {} }),
      rex.layout.block({ flavor = SHELL_FLAVOR, options = right_opts })
    ))
    return { window_id = win and win.window_id }
  end,
})

pane_action({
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

pane_action({
  name = "aidememo_hosts",
  title = "AideMemo: Rex Hosts & Cluster…",
  description = "Inspect Rex cluster role, hosts, tabs, or sync all sources both ways",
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
      local win = open_command_window({ "aidememo", "rex", "hosts", "--probe" }, ctx, true)
      return { window_id = win and win.window_id }
    elseif chosen == "_sessions" then
      local win = open_command_window({ "aidememo", "rex", "sessions" }, ctx, true)
      return { window_id = win and win.window_id }
    elseif chosen == "_tabs" then
      local win = open_command_window({ "aidememo", "rex", "tabs" }, ctx, true)
      return { window_id = win and win.window_id }
    end
    return { selected = chosen, role = data.role }
  end,
})

local function share_picker(ctx, args)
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
    {id="replacements", title=data.replacements and "Follow replacements on unchanged copies" or "No replacement support in last exchange",
     subtitle=string.format("Last exchange · %d copies superseded · local edits and pins protected", data.superseded or 0)},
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
      string.format("Sent %d · received %d · superseded %d", data.sent, data.accepted, data.superseded or 0))
  end
  return data
end

pane_action({
  name="aidememo_project_share", title="AideMemo: Project Sharing…",
  description="Check the current project's peer connection, pause or resume sharing",
  category="AideMemo", keywords="aidememo project sync share primary client offline",
  args={json="boolean?"}, run=share_picker,
})

local function review_picker(ctx, args)
  local pending = decode_json(run_aidememo({"--json","rex","memory","pending"},ctx))
  if args and args.json then return {count=#pending} end
  if #pending == 0 then
    empty_pick("AideMemo: Review Memory", "No pending suggestions", "This pane's memory scope is up to date")
    return {count=0}
  end
  local items, by_id = {}, {}
  for _, entry in ipairs(pending) do
    by_id[entry.id] = entry
    local subtitle = entry.source_id .. " · " .. entry.fact_type
    if entry.reference then subtitle = subtitle .. " · " .. entry.reference end
    items[#items+1] = {id=entry.id, title=entry.summary, subtitle=subtitle}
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
  if entry.reference then
    local hint = "Reference · " .. entry.reference
    choices[2].subtitle = choices[3] and ("Eligible memory syncs · " .. hint) or hint
    if choices[3] then choices[3].subtitle = hint end
  end
  if entry.git_head then
    choices[#choices+1] = {id="head",title="Use captured commit…",subtitle="Verify this revision first · " .. entry.git_head}
  end
  choices[#choices+1] = {id="cite",title=entry.reference and "Replace reference…" or "Save with reference…",subtitle="Attach a document or commit to this local record"}
  choices[#choices+1] = {id="discard",title="Discard suggestion",subtitle="No fact will be saved"}
  local action = rex.ui.pick({title="Review · " .. entry.source_id,items=choices})
  local reference
  if action == "cite" or action == "head" then
    local cancel
    reference, cancel = prompt_if_empty(action == "head" and entry.git_head or nil, {
      title="Evidence for " .. entry.source_id, placeholder="docs/adr.md#decision or git revision",confirm="Continue",
    })
    if not reference then return cancel end
    local saves = {{id="cancel",title="Keep pending"},{id="approve",title="Save to " .. entry.source_id,subtitle=reference}}
    if selected_project(share, entry.source_id) then
      saves[2].subtitle = "Eligible memory syncs without the reference"
      saves[3] = {id="local",title="Keep on this Mac",subtitle="Exclude this new fact from project sharing"}
    end
    action = rex.ui.pick({title="Confirm · " .. reference,items=saves})
  end
  if action ~= "approve" and action ~= "discard" and action ~= "local" then return {cancelled=true} end
  local cmd = {"--json","rex","memory",action == "local" and "approve" or action}
  if action == "local" then cmd[#cmd+1] = "--local-only" end
  if reference then
    cmd[#cmd+1] = "--source"
    cmd[#cmd+1] = reference
  end
  cmd[#cmd+1] = selected
  local result = decode_json(run_aidememo(cmd,ctx))
  empty_pick("AideMemo: Review Memory",action == "discard" and "Suggestion discarded" or "Memory saved",entry.source_id)
  return result
end

pane_action({
  name="aidememo_review_memory", title="AideMemo: Review Memory…",
  description="Approve or discard suggestions for this pane",
  category="AideMemo", keywords="aidememo review pending save approve", args={json="boolean?"}, run=review_picker,
})

-- Advisory only. Never replay a terminal's argv, environment or keystrokes.
local function terminal_info(ctx, method)
  local ok, data = pcall(rex.block.call, TERMINAL_CREATOR, method,
    {session_id=ctx.session_id, block_id=ctx.block_id})
  if ok and data then return data end
  return rex_json({"block","call","-s",ctx.session_id,"-b",ctx.block_id,method})
end

local function live_turn(ctx, row)
  local status = terminal_info(ctx,"program_status")
  local proc = terminal_info(ctx,"process")
  local fg = proc and proc.foreground
  if not fg or fg.pid ~= row.pid or fg.name ~= row.agent or fg.cwd ~= ctx.cwd then return "unknown" end
  local expected = row.agent == "claude" and "claude-code" or "codex"
  local turn
  for _, r in ipairs(status and status.records or {}) do
    if not r.owner or r.owner.pid ~= fg.pid or r.app ~= expected then return "unknown" end
    local state = r.state == "done" and "idle" or r.state
    if state ~= "working" and state ~= "idle" then return "unknown" end
    if turn and state ~= turn then return "unknown" end
    turn = state
  end
  return turn or "unknown"
end

local function resume_hint(ctx, row)
  if row.agent == "codex" then return "resume" end
  local records = terminal_info(ctx,"program_resume_records")
  local id
  for _, r in ipairs(records and records.records or {}) do
    if r.chosen == true then
      local cmd = r.command
      if id or r.trusted ~= true or not r.owner or r.owner.pid ~= row.pid or r.cwd ~= ctx.cwd
        or (r.program ~= "claude" and r.program ~= "claude-code")
        or type(cmd) ~= "table" or cmd[1] ~= "claude" or cmd[2] ~= "--resume"
        or type(cmd[3]) ~= "string" or #cmd[3] ~= 36
        or not cmd[3]:match("^%x%x%x%x%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%x%x%x%x%x%x%x%x$") then
        return "--resume"
      end
      id = cmd[3]
    end
  end
  return id and ("--resume " .. id) or "--resume"
end

local function check_agent(ctx, alerts)
  local cmd = {"--json","rex","memory","connections"}
  if alerts then cmd[5],cmd[6] = "--alerts",alerts end
  local report = decode_json(run_aidememo(cmd,ctx))
  local data = {turn="unknown",image="unknown",ready=false,alerts=report.alerts,
    desktop_supported=report.desktop_supported}
  for _, row in ipairs(report.agents or {}) do
    if row.block_id == ctx.block_id and row.session_id == ctx.session_id then
      data.agent, data.pid, data.image = row.agent, row.pid, row.image
      data.turn = live_turn(ctx, row)
      data.ready = data.turn == "idle" and row.ready == true
      break
    end
  end
  return data
end

local function connection_picker(ctx,args)
  local title = "AideMemo: Check Agent MCP"
  local ok, data = pcall(check_agent,ctx)
  if not ok then
    if args and args.json then error(data,0) end
    empty_pick(title,"Check the memory observer","Run aidememo rex memory status on this host")
    return {cancelled=true}
  end
  if args and args.json then return data end
  local reason = {
    current="Installed executable in use · no refresh indicated",
    different="Different executable · older build or another installation",
    unobserved="No direct child seen · a daemon connection may be normal",
    unknown="Cannot verify a direct AideMemo process",
  }
  local items = {{id="keep",title="Keep working",subtitle=reason[data.image]}}
  if data.ready then
    items[#items+1] = {id="guide",title="Show restart and resume steps",
      subtitle="Optional · no commands will run"}
  elseif data.image ~= "current" then
    items[1].title = data.turn == "working" and "Wait for this turn to finish" or "Recheck when the agent is idle"
  end
  if data.desktop_supported then
    items[#items+1] = {id="alerts",title=data.alerts and "Mute after-turn notices" or "Enable after-turn notices",
      subtitle="All local panes using this store"}
  end
  local pick = rex.ui.pick({title=title .. " · " .. (data.agent or "terminal") .. " · " .. ctx.block_id:sub(-6),items=items})
  if pick == "alerts" then
    local updated = check_agent(ctx,data.alerts and "off" or "on")
    empty_pick(title,updated.alerts and "After-turn notices enabled" or "After-turn notices muted")
  elseif pick == "guide" and data.ready then
    local hint = resume_hint(ctx,data)
    local fresh = check_agent(ctx)
    if not fresh.ready or fresh.agent ~= data.agent or fresh.pid ~= data.pid or fresh.image ~= data.image then
      empty_pick(title,"Pane or connection changed","Check again when idle")
      return {cancelled=true}
    end
    rex.ui.pick({title="Resume " .. data.agent .. " · instructions only",items={
      {id="save",title="1. Confirm the turn ended and save drafts",subtitle="Skip restart if your existing MCP connection works as intended"},
      {id="exit",title="2. Exit the agent normally and keep this terminal open",subtitle="Use the same project directory, launcher and account"},
      {id="resume",title="3. Append to your original launcher: " .. hint,subtitle="Choose the same conversation if prompted. Stop if unsure."},
      {id="verify",title="4. Reopen Check Agent MCP",subtitle="Verify the executable and try a memory read"},
    }})
  end
  return {ok=true}
end

pane_action({
  name = "aidememo_agent_mcp",
  title = "AideMemo: Check Agent MCP",
  description = "Inspect a local agent and see optional resume steps after a turn",
  category = "AideMemo",
  keywords = "aidememo mcp connection restart resume",
  args = { json = "boolean?" },
  run = connection_picker,
})

local function propose_tab_fact(ctx,data,audit)
  local facts,projects={},{}
  for _,f in ipairs(data.recent_facts or {}) do
    facts[#facts+1]={id=f.id,title=f.preview,subtitle=f.fact_type}
  end
  local id=rex.ui.pick({title="Choose a tab memory to propose",items=facts})
  if not id then return {cancelled=true} end
  for _,name in ipairs(audit.promotion_targets) do
    projects[#projects+1]={id=name,title=name,subtitle="Local review queue · keeps the original"}
  end
  local project=rex.ui.pick({title="Choose a registered workspace",items=projects})
  if not project then return {cancelled=true} end
  local confirm=rex.ui.pick({title="Propose to " .. project .. "?",items={
    {id="cancel",title="Cancel"},
    {id="queue",title="Send the full fact for review",subtitle="No approval or peer sync yet"},
  }})
  if confirm~="queue" then return {cancelled=true} end
  local ok,result=pcall(run_aidememo,{"--json","rex","memory","promote","--to",project,id},ctx)
  if not ok then
    empty_pick("AideMemo","Cannot propose this memory","Check the tab, privacy tags and project")
    return {cancelled=true}
  end
  local out=decode_json(result)
  local status={queued="Queued",duplicate="Already pending",known="Already recorded",full="Queue full"}
  empty_pick("AideMemo · " .. project,status[out.status] or "Check status",
    out.pending and "Open Review Memory in the destination workspace" or "No suggestion added")
  return out
end

-- Read the actual pane context even when an agent has no MCP or startup hook.
pane_action({
  name = "aidememo_pane_context",
  title = "AideMemo: View Pane Memory",
  description = "Show scoped memory and pending handoffs without typing into the pane",
  category = "AideMemo",
  keywords = "aidememo context memory pane",
  args = { json = "boolean?" },
  run = function(ctx, args)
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
    local available, audit = pcall(function()
      return decode_json(run_aidememo({"--json","rex","memory","audit"},ctx))
    end)
    if available and audit.coverage then
      local c = audit.coverage
      local detail = audit.source_id .. " · " .. audit.origin .. " · " .. c.pinned .. " pinned"
      items[#items+1] = {id="_audit",title=c.current .. " current facts · " .. c.with_source .. " with references",subtitle=detail}
      if audit.origin=="pane" and not audit.workspace then
        items[#items].subtitle="Tab only · no matching workspace"
        if #(audit.promotion_targets or {})>0 and #(data.recent_facts or {})>0 then
          items[#items+1]={id="_promote",title="Propose a tab memory to a project…"}
        end
      end
      if audit.pending > 0 then
        items[#items+1] = {id="_review",title="Review pending suggestions (" .. audit.pending .. ")"}
      end
    end
    items[#items+1] = {id="_mcp",title="Check Agent MCP",subtitle="Connection and resume steps after a turn"}
    local scope = trim(data.scope and data.scope.read_source_id)
    local pick = rex.ui.pick({title="AideMemo: " .. (scope ~= "" and scope or "Pane Memory"), items=items})
    if pick == "_promote" then return propose_tab_fact(ctx,data,audit) end
    if pick == "_mcp" then return connection_picker(ctx) end
    if pick == "_audit" then
      local c = audit.coverage
      local rows = {
        {id="scope",title="Write scope · " .. audit.source_id,subtitle="Selected by " .. audit.origin},
        {id="counts",title=c.current .. " current · " .. c.replaced .. " replaced",subtitle=c.pinned .. " pinned"},
        {id="refs",title=c.with_source .. " with references · " .. c.with_actor .. " with authors",subtitle="Counts cover current facts in this write scope only"},
      }
      local n=audit.review or {}
      rows[#rows+1]={id="queue",title=(n.queued or 0) .. " queued · " .. (n.approved or 0) .. " approved · " .. (n.discarded or 0) .. " discarded",
        subtitle=((n.known or 0)+(n.duplicate or 0)) .. " duplicates skipped · " .. (n.full or 0) .. " blocked by capacity"}
      if audit.ratings then
        rows[#rows+1]={id="ratings",title=audit.ratings.helpful .. " helpful · " .. audit.ratings.unhelpful .. " unhelpful",
          subtitle="Explicit search ratings on current facts"}
      end
      if audit.origin == "pane" and not audit.workspace then
        rows[#rows+1] = {id="map",title="No matching workspace",subtitle="Register a workspace with aidememo project create --workspace"}
      end
      if audit.pending > 0 then rows[#rows+1] = {id="_review",title="Review pending suggestions (" .. audit.pending .. ")"} end
      pick = rex.ui.pick({title="AideMemo: Memory Audit", items=rows})
    end
    if pick == "_share" then return share_picker(ctx) end
    if pick == "_review" then return review_picker(ctx) end
    return {ok=true, cache_hit=data.memory_cache_hit}
  end,
})

pane_action({
  name = "aidememo_prime_pane",
  title = "AideMemo: Prime Current Agent Pane",
  description = "Send a one-line prompt to the active agent pane so it loads AideMemo tab scope and pending handoffs",
  category = "AideMemo",
  keywords = "aidememo prime bootstrap agent pane session-start context",
  run = function(ctx, _args)
    local msg = "Run `aidememo rex session-start` (or call `aidememo_context` and `aidememo_handoff_inbox`) to load this Rex tab's AideMemo memory scope and pending handoffs."
    run_aidememo({ "rex", "wake", "--block", tostring(ctx.block_id), "--message", msg }, ctx)
    return { ok = true, block_id = tostring(ctx.block_id) }
  end,
})

return M
