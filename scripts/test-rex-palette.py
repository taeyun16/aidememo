#!/usr/bin/env python3
"""Exercise the shipped Lua actions with fake terminals, pickers and commands."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PRELUDE = r'''
local actions, calls, choices, windows = {}, {}, {}, {}
local dir, fallback, current = "/project", false, "/project"
local tab_only=false
local bound = "tracked"
local agent, pid, state, image = "codex",42,"working","different"
local trusted, changed, hint = true,false,nil
local uuid="12345678-1234-1234-1234-123456789abc"
local function reply(value) return {ok=true,stdout=value} end
local function exec(cmd,opts)
  local line = table.concat(cmd," ")
  if cmd[1] == "rex" then
    if cmd[3] == "do" then
      return reply({{block_id="b",session_id="s",program="codex",cwd=dir},
                    {block_id="other",session_id="elsewhere",cwd="/private"}})
    elseif cmd[3] == "block" then
      assert(cmd[#cmd]=="process" and cmd[6]=="s" and cmd[8]=="b",line)
      return reply({foreground={cwd=current}})
    elseif cmd[3] == "hosts" then
      return reply({hosts={{host={label="peer"}}}})
    end
    assert(line=="rex --autostart=false -S peer do -s s -b b aidememo_project_share json=true --json",line)
    return reply({role="client"})
  end
  assert(cmd[1]=="/Our Bin/am" and opts.cwd==dir and opts.env.REX_BLOCK=="b",line)
  calls[#calls+1] = line
  if line:find("memory connections") then
    return reply({alerts=not line:find("alerts off"),desktop_supported=true,agents={
      {block_id="b",session_id="s",agent=agent,pid=42,turn="idle",image=image,ready=image~="current"}}})
  elseif line:find("memory context") then
    return reply({scope={read_source_id="work",session_id=bound},recent_facts={{id="f",preview="text"}}})
  elseif line:find("session list") then return reply({{name="selected",fact_count=2}})
  elseif line:find("memory audit") then
    return reply({source_id="work",origin=tab_only and "pane" or "workspace",review={queued=2},ratings={helpful=1,unhelpful=0},promotion_targets={"work"},pending=1,coverage={current=3,with_source=2,with_actor=1,replaced=1,pinned=0}})
  elseif line:find("memory promote") then return reply({status="queued",pending=true})
  elseif line:find("memory pending") then
    return reply({{id="q",summary="idea",source_id="work",fact_type="decision",reference="docs/adr.md",git_head=string.rep("a",40)}})
  elseif line:find("share status") then
    return reply({configured=true,role="client",selected=true,projects={"work"},current_project="work"})
  elseif line:find("rex hosts") then return reply({role="client"})
  elseif line:find("rex tabs") then return reply({tabs={{window_id="w"}}})
  elseif line:find("handoff board") then return reply({assignments={{assignment={handoff_id="h"}}}})
  elseif line:find("search") then return reply({{fact_id="f",source_id="work",content=string.rep("한",30)}})
  elseif line:find("fact get") then return reply({tags={"local-only"}})
  end
  return reply({id="f"})
end
local rex = {
  set=function() end, match={under=function() return {} end},
  action=function(spec) actions[spec.name]=spec.run end,
  block={call=function(_,method,params)
    assert(params.session_id=="s" and params.block_id=="b")
    if fallback=="url" and method=="pwd" then return {pwd="file:///pro%6Aect"} end
    if fallback then return {} end
    if method=="process" then return {foreground={cwd=dir,pid=pid,name=agent}} end
    if method=="program_status" then
      return {records={{app=agent=="claude" and "claude-code" or "codex",owner={pid=pid},state=state}}}
    end
    if method=="program_resume_records" then
      return {records={{owner={pid=pid},program=agent,trusted=trusted,chosen=true,cwd=dir,
        command={"claude","--resume",uuid,"--ignored"}}}}
    end
  end},
  layout={block=function(spec) return spec.options end,
    horizontal=function(_,left,right) return {left=left,right=right} end},
  session={new_window=function(spec)
    assert(spec.session_id=="s")
    windows[#windows+1]=spec.layout
    return {window_id="new"}
  end},
  json={decode=function(x) return x end},
  ui={pick=function(spec)
    local id=table.remove(choices,1)
    if id=="guide" and changed then pid=43 end
    if spec.items[3] and spec.items[3].id=="resume" then hint=spec.items[3].title end
    if id then
      for _,item in ipairs(spec.items) do if item.id==id then return id end end
      error("missing picker option " .. id)
    end
  end,input=function() return "test" end},
  exec=exec
}
local function load_plugin()
'''
TESTS = r'''
end
local plugin = load_plugin()
plugin.binary="/Our Bin/am"
local ctx={origin="palette",session_id="s",block_id="b"}
local seen={}
local function invoke(name,picks,args,target)
  choices=picks or {}
  seen[name]=true
  local result=actions["aidememo_"..name](target or ctx,args or {})
  assert(#choices==0,name)
  return result
end
assert(invoke("search",{"f"},{query="hello"}).fact_id=="f")
assert(windows[1].cwd==dir and windows[1].command[6]=="work")
assert(invoke("remember",{"decision","local"}).fact_id=="f")
assert(calls[#calls-1]:find("--tags local-only",1,true))
assert(invoke("handoff_board",{"h"}).handoff_id=="h")
assert(invoke("session_canvas").window_id=="new")
assert(windows[3].command[4]=="tracked" and windows[3].command[6]=="work")
assert(invoke("workspace").window_id=="new")
assert(windows[4].right.command[1]==plugin.binary and windows[4].right.cwd==dir)
bound=nil
assert(invoke("session_canvas",{"selected"}).window_id=="new")
assert(windows[5].command[4]=="selected")
assert(invoke("workspace").window_id=="new")
assert(windows[6].right.command[2]=="handoff" and windows[6].right.command[3]=="board")
assert(invoke("tab_link",{"w"}).linked=="w")
assert(invoke("hosts",{"_sync","cancel"}).cancelled)
assert(calls[#calls]:find("rex hosts"))
assert(invoke("prime_pane").block_id=="b")
assert(calls[#calls]:find("wake --block b",1,true))
assert(invoke("review_memory",{"q","local"}).id=="f")
assert(calls[#calls]:find("approve --local-only q",1,true))
assert(invoke("review_memory",{"q","head","approve"}).id=="f")
assert(calls[#calls]:find("approve --source " .. string.rep("a",40) .. " q",1,true))
assert(invoke("review_memory",{"q","cite","local"}).id=="f")
assert(calls[#calls]:find("approve --local-only --source test q",1,true))
assert(invoke("review_memory",{"q","cite","cancel"}).cancelled)
assert(calls[#calls]:find("share status"))
assert(invoke("pane_context",{"_audit","_review","q","cancel"}).cancelled)
invoke("project_share",{"replacements"})
invoke("project_share",{"toggle","cancel"})
assert(calls[#calls]:find("share status"))
assert(invoke("pane_context",{"_review","q","cancel"}).cancelled)
assert(not invoke("agent_mcp",{},{json=true}).ready)
assert(invoke("pane_context",{"_mcp","keep"}).ok)
assert(invoke("agent_mcp",{"alerts"}).ok)
assert(calls[#calls]:find("alerts off"))
state="done"
assert(invoke("agent_mcp",{"guide"}).ok and hint:match("launcher: resume$"))
changed=true
assert(invoke("agent_mcp",{"guide"}).cancelled)
changed,pid,agent=false,42,"claude"
assert(invoke("agent_mcp",{"guide"}).ok and hint:sub(-36)==uuid)
trusted=false
assert(invoke("agent_mcp",{"guide"}).ok and hint:sub(-8)=="--resume")
trusted,uuid=true,"bad input"
assert(invoke("agent_mcp",{"guide"}).ok and hint:sub(-8)=="--resume")
state="error"
assert(not invoke("agent_mcp",{},{json=true}).ready)
state,image="idle","current"
assert(not invoke("agent_mcp",{},{json=true}).ready)
tab_only=true
assert(invoke("pane_context",{"_audit","ratings"}).ok)
assert(invoke("pane_context",{"_promote","f","work","cancel"}).cancelled)
assert(invoke("pane_context",{"_promote","f","work","queue"}).pending)
assert(calls[#calls]:find("memory promote --to work f",1,true))
tab_only=false
for name in pairs(actions) do assert(seen[name:sub(10)],name) end
fallback="url"
assert(invoke("pane_context",{}, {json=true}).scope.read_source_id=="work")
fallback=true
assert(invoke("pane_context",{}, {json=true}).scope.read_source_id=="work")
assert(invoke("pane_context",{"b"},{},{origin="palette"}).ok)
local count=#calls
assert(invoke("remember",{},{},{origin="palette"}).cancelled)
current="/moved"
assert(invoke("prime_pane",{"b"},{},{origin="palette"}).cancelled)
for _,name in ipairs({"pane_context","review_memory","project_share"}) do
  local ok,err=pcall(actions["aidememo_"..name],{origin="palette"},{json=true})
  assert(not ok and err:find("No terminal target",1,true))
end
local peer={server="peer",session_id="s",block_id="b",origin="palette"}
assert(invoke("project_share",{}, {json=true},peer).role=="client")
assert(invoke("agent_mcp",{}, {},peer).cancelled)
assert(invoke("remember",{},{content="secret"},peer).cancelled)
assert(#calls==count)
'''


def main():
    plugin = (ROOT / "plugins/rex/aidememo.lua").read_text()
    if plugin != (ROOT / "crates/aidememo-cli/assets/rex/aidememo.lua").read_text():
        raise SystemExit("Rex plugin and bundled copy differ")
    with tempfile.TemporaryDirectory() as tmp:
        script = Path(tmp) / "test.lua"
        script.write_text(PRELUDE + plugin + TESTS)
        if shutil.which("rex"):
            check = subprocess.run(
                ["rex", "config", "check", str(script), "--json"],
                capture_output=True, text=True,
            )
            diagnostics = json.loads(check.stdout or "{}").get("diagnostics")
            if check.returncode or diagnostics:
                raise SystemExit(diagnostics or check.stderr)
        else:
            subprocess.run(["lua", str(script)], check=True)
    print("Rex palette checks passed")


if __name__ == "__main__":
    main()
