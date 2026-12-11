//! 4-Tier Rex session/tab inspection, cross-session tab movement, linking, and target block lookup.

use super::topology::{
    RexLocation, RexSessionBinding, RexSessionMove, RexWindowInfo, RexWindowList, binding_key,
    default_tab_source, ensure_tab_binding, evict_if_needed, is_rex_disabled, load_registry,
    query_rex_location, query_rex_window_list, query_rex_window_list_for_session,
    record_tab_session_move, resolve_binding_for_store, resolve_current_tab_location, rex_binary,
    rex_sessions_path, run_rex_cmd, save_registry,
};
use crate::rex_tty::{clean_opt, env_nonempty};
use crate::to_pretty_json;
use aidememo_core::time::current_epoch_ms;
use aidememo_core::{AideMemoError, Config};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct RexSessionInfo {
    pub session_id: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct RexSessionSummary {
    session_id: String,
    label: Option<String>,
    tab_count: usize,
    pane_count: usize,
    bound_tabs: usize,
    active: bool,
    session_source: String,
}

#[derive(Debug, Clone, Serialize)]
struct TabSummary {
    window_id: String,
    label: Option<String>,
    host_id: Option<String>,
    rex_session_id: String,
    rex_session_label: Option<String>,
    pane_count: usize,
    active: bool,
    binding_key: String,
    source_id: Option<String>,
    aidememo_session_id: Option<String>,
    linked_sources: Vec<String>,
    session_history: Vec<RexSessionMove>,
}

pub(super) fn query_rex_sessions(host: Option<&str>) -> Result<Vec<RexSessionInfo>, AideMemoError> {
    let stdout = run_rex_cmd(
        &rex_binary(),
        host,
        &["session", "ls", "--json"],
        "rex session ls",
    )?;
    let val: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|e| crate::cmd::internal_err("parse `rex session ls --json`", e))?;
    let arr = match val {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(ref map) => map
            .get("sessions")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(sid) = item
            .get("session_id")
            .or_else(|| item.get("id"))
            .and_then(|v| v.as_str())
            .and_then(|s| clean_opt(Some(s)))
        {
            let label = item
                .get("label")
                .and_then(|v| v.as_str())
                .and_then(|s| clean_opt(Some(s)));
            out.push(RexSessionInfo {
                session_id: sid,
                label,
            });
        }
    }
    Ok(out)
}

pub(super) fn query_all_rex_windows(
    host: Option<&str>,
    session_filter: Option<&str>,
    all_sessions: bool,
) -> Result<Vec<(Option<RexSessionInfo>, RexWindowList)>, AideMemoError> {
    let sessions = query_rex_sessions(host).ok();
    if let Some(filter) = clean_opt(session_filter) {
        if let Some(list) = sessions.as_ref()
            && let Some(matched) = match_session(list, &filter)
        {
            let mut wl = query_rex_window_list_for_session(host, Some(&matched.session_id))?;
            if wl.label.is_none() {
                wl.label = matched.label.clone();
            }
            return Ok(vec![(Some(matched.clone()), wl)]);
        }
        let wl = query_rex_window_list_for_session(host, Some(&filter))?;
        let info = RexSessionInfo {
            session_id: wl.session_id.clone().unwrap_or(filter),
            label: wl.label.clone(),
        };
        return Ok(vec![(Some(info), wl)]);
    }

    if all_sessions
        && let Some(list) = sessions.as_ref()
        && !list.is_empty()
    {
        let mut results = Vec::with_capacity(list.len());
        for s in list {
            if let Ok(mut wl) = query_rex_window_list_for_session(host, Some(&s.session_id)) {
                if wl.label.is_none() {
                    wl.label = s.label.clone();
                }
                results.push((Some(s.clone()), wl));
            }
        }
        if !results.is_empty() {
            return Ok(results);
        }
    }

    let mut wl = query_rex_window_list(host)?;
    let info = wl.session_id.as_ref().map(|sid| {
        let label = wl.label.clone().or_else(|| {
            sessions
                .as_ref()
                .and_then(|list| list.iter().find(|s| s.session_id == *sid))
                .and_then(|s| s.label.clone())
        });
        wl.label = label.clone();
        RexSessionInfo {
            session_id: sid.clone(),
            label,
        }
    });
    Ok(vec![(info, wl)])
}

pub(super) fn run_sessions(
    store_path: &Path,
    config: &Config,
    host: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let host_opt = clean_opt(host.as_deref()).or_else(|| env_nonempty("REX_HOST"));
    let snapshot = collect_topology_snapshot(store_path, config, host_opt.as_deref(), None, true)?;
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "active_session_id": snapshot.active_session_id,
                "active_window_id": snapshot.active_window_id,
                "sessions": snapshot.sessions,
            }),
            "rex sessions",
        );
    }
    if snapshot.sessions.is_empty() {
        return Ok("No Rex sessions found.".to_string());
    }
    let mut lines = Vec::with_capacity(snapshot.sessions.len() + 1);
    lines.push("ACTIVE  SESSION_ID  LABEL  TABS  PANES  BOUND  SOURCE".to_string());
    for s in &snapshot.sessions {
        let marker = if s.active { "*" } else { "-" };
        lines.push(format!(
            "{marker}  {}  {}  {}  {}  {}  {}",
            s.session_id,
            s.label.as_deref().unwrap_or("-"),
            s.tab_count,
            s.pane_count,
            s.bound_tabs,
            s.session_source,
        ));
    }
    Ok(lines.join("\n"))
}

pub(super) fn run_tabs(
    store_path: &Path,
    config: &Config,
    host: Option<String>,
    session: Option<String>,
    all: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    let host_opt = clean_opt(host.as_deref()).or_else(|| env_nonempty("REX_HOST"));
    let all_sessions = all || clean_opt(session.as_deref()).is_none();
    let snapshot = collect_topology_snapshot(
        store_path,
        config,
        host_opt.as_deref(),
        session.as_deref(),
        all_sessions,
    )?;
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "session_id": snapshot.active_session_id,
                "active_window_id": snapshot.active_window_id,
                "sessions": snapshot.sessions,
                "tabs": snapshot.tabs,
            }),
            "rex tabs",
        );
    }
    if snapshot.tabs.is_empty() {
        return Ok("No Rex tabs found.".to_string());
    }
    let mut lines = Vec::with_capacity(snapshot.tabs.len() + 1);
    lines.push("ACTIVE  SESSION  WINDOW_ID  LABEL  PANES  SOURCE_ID  MOVES  LINKED".to_string());
    for tab in &snapshot.tabs {
        let marker = if tab.active { "*" } else { "-" };
        let sess_label = tab
            .rex_session_label
            .as_deref()
            .unwrap_or(&tab.rex_session_id);
        let linked = if tab.linked_sources.is_empty() {
            "-".to_string()
        } else {
            tab.linked_sources.join(",")
        };
        lines.push(format!(
            "{marker}  {sess_label}  {}  {}  {}  {}  {}  {linked}",
            tab.window_id,
            tab.label.as_deref().unwrap_or("-"),
            tab.pane_count,
            tab.source_id.as_deref().unwrap_or("-"),
            tab.session_history.len(),
        ));
    }
    Ok(lines.join("\n"))
}

pub fn collect_topology_json(
    store_path: &Path,
    config: &Config,
    host: Option<&str>,
    session: Option<&str>,
) -> Result<serde_json::Value, AideMemoError> {
    let host_opt = clean_opt(host).or_else(|| env_nonempty("REX_HOST"));
    let all_sessions = clean_opt(session).is_none();
    let snap = collect_topology_snapshot(
        store_path,
        config,
        host_opt.as_deref(),
        session,
        all_sessions,
    )?;
    serde_json::to_value(snap).map_err(|e| crate::cmd::internal_err("serialize rex topology", e))
}

#[derive(Debug, Clone, Serialize)]
struct RexTopologySnapshot {
    active_session_id: Option<String>,
    active_window_id: Option<String>,
    sessions: Vec<RexSessionSummary>,
    tabs: Vec<TabSummary>,
}

fn collect_topology_snapshot(
    store_path: &Path,
    config: &Config,
    host: Option<&str>,
    session_filter: Option<&str>,
    all_sessions: bool,
) -> Result<RexTopologySnapshot, AideMemoError> {
    let window_lists = query_all_rex_windows(host, session_filter, all_sessions)?;
    let whoami = query_rex_location(host).ok();
    let registry_path = rex_sessions_path()?;
    let registry = load_registry(&registry_path).unwrap_or_default();
    let allow_any_store = config.rex.role.eq_ignore_ascii_case("client");

    let active_session_id = whoami
        .as_ref()
        .map(|l| l.session_id.clone())
        .or_else(|| window_lists.first().and_then(|(_, w)| w.session_id.clone()));
    let active_window_id = whoami
        .as_ref()
        .and_then(|l| l.window_id.clone())
        .or_else(|| {
            window_lists
                .first()
                .and_then(|(_, w)| w.active_window_id.clone())
        });

    let mut sessions = Vec::with_capacity(window_lists.len());
    let mut tabs = Vec::new();
    for (sess_info, wlist) in &window_lists {
        let sid = sess_info
            .as_ref()
            .map(|s| s.session_id.clone())
            .or_else(|| wlist.session_id.clone())
            .or_else(|| whoami.as_ref().map(|l| l.session_id.clone()))
            .unwrap_or_default();
        let slabel = sess_info
            .as_ref()
            .and_then(|s| s.label.clone())
            .or_else(|| wlist.label.clone());
        let mut sess_panes = 0usize;
        let mut bound_tabs = 0usize;

        for win in &wlist.windows {
            let pane_count: usize = win.layers.iter().map(|l| l.blocks.len()).sum();
            sess_panes += pane_count;
            let host_id =
                window_host_id(win).or_else(|| whoami.as_ref().and_then(|l| l.host_id.clone()));
            let loc = RexLocation {
                session_id: sid.clone(),
                session_label: slabel.clone(),
                host_id: host_id.clone(),
                window_id: Some(win.window_id.clone()),
                window_label: win.label.clone(),
                block_id: win.focused_block_id.clone(),
            };
            let key = binding_key(&loc);
            let binding = resolve_binding_for_store(&registry, &key, store_path, allow_any_store);
            if binding
                .as_ref()
                .is_some_and(|b| !b.aidememo_session_id.trim().is_empty())
            {
                bound_tabs += 1;
            }
            let source_id = binding
                .as_ref()
                .and_then(|b| b.source_id.clone())
                .or_else(|| {
                    config
                        .rex
                        .tab_isolation
                        .then(|| format!("rex-tab:{}", win.window_id))
                });
            let is_active = match (&active_window_id, &wlist.active_window_id) {
                (Some(aw), _) if active_session_id.as_deref() == Some(sid.as_str()) => {
                    aw == &win.window_id
                }
                (_, Some(w_aw)) => w_aw == &win.window_id,
                _ => false,
            };
            tabs.push(TabSummary {
                window_id: win.window_id.clone(),
                label: win.label.clone(),
                host_id,
                rex_session_id: sid.clone(),
                rex_session_label: slabel.clone(),
                pane_count,
                active: is_active,
                binding_key: key,
                source_id,
                aidememo_session_id: binding
                    .as_ref()
                    .and_then(|b| clean_opt(Some(&b.aidememo_session_id))),
                linked_sources: binding
                    .as_ref()
                    .map(|b| b.linked_sources.clone())
                    .unwrap_or_default(),
                session_history: binding.map(|b| b.session_history).unwrap_or_default(),
            });
        }

        sessions.push(RexSessionSummary {
            session_id: sid.clone(),
            label: slabel,
            tab_count: wlist.windows.len(),
            pane_count: sess_panes,
            bound_tabs,
            active: active_session_id.as_deref() == Some(sid.as_str()),
            session_source: format!("rex-session:{sid}"),
        });
    }

    Ok(RexTopologySnapshot {
        active_session_id,
        active_window_id,
        sessions,
        tabs,
    })
}

pub(super) fn run_move_tab(
    store_path: &Path,
    to_session: String,
    from_session: Option<String>,
    focus: bool,
    host: Option<String>,
    tab: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let host_opt = clean_opt(host.as_deref()).or_else(|| env_nonempty("REX_HOST"));
    let registry_path = rex_sessions_path()?;
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let fallback_loc = resolve_current_tab_location(&mut registry, host_opt.as_deref()).ok();
    let windows = query_all_rex_windows(host_opt.as_deref(), from_session.as_deref(), true)?;

    let before_loc = match clean_opt(tab.as_deref()) {
        Some(ref q) => find_window_across_sessions(&windows, q, fallback_loc.as_ref())
            .ok_or_else(|| AideMemoError::InvalidInput(format!("no Rex tab matching {q:?}")))?,
        None => fallback_loc.ok_or_else(|| {
            AideMemoError::InvalidInput(
                "pass TAB or run inside a Rex pane to move the active tab".into(),
            )
        })?,
    };
    let wid = before_loc.window_id.clone().ok_or_else(|| {
        AideMemoError::InvalidInput("resolved Rex location has no window_id".into())
    })?;

    let sessions = query_rex_sessions(host_opt.as_deref()).ok();
    let target_session_info = sessions
        .as_ref()
        .and_then(|list| match_session(list, &to_session).cloned());
    let dest_arg = target_session_info
        .as_ref()
        .map(|s| s.session_id.clone())
        .unwrap_or_else(|| to_session.clone());
    let dest_label = target_session_info
        .as_ref()
        .and_then(|s| s.label.clone())
        .or_else(|| (!to_session.starts_with("session:")).then(|| to_session.clone()));

    let mut args = vec!["window", "move"];
    args.push(&wid);
    if !before_loc.session_id.is_empty() {
        args.extend(["-s", &before_loc.session_id]);
    }
    args.extend(["--to", &dest_arg]);
    if focus {
        args.push("--focus");
    }
    run_rex_cmd(&rex_binary(), host_opt.as_deref(), &args, "rex window move")?;

    let updated = record_tab_session_move(
        &registry_path,
        store_path,
        &before_loc,
        &dest_arg,
        dest_label,
    )?;
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true,
                "window_id": wid,
                "from_session_id": before_loc.session_id,
                "to_session_id": updated.rex_session_id,
                "to_session_label": updated.rex_session_label,
                "source_id": updated.source_id,
                "session_history": updated.session_history,
            }),
            "rex move-tab",
        );
    }
    Ok(format!(
        "Moved Rex tab {} ({} -> {}) keeping source={} (history={} moves)",
        wid,
        before_loc.session_id,
        updated
            .rex_session_label
            .as_deref()
            .unwrap_or(&updated.rex_session_id),
        updated.source_id.as_deref().unwrap_or("-"),
        updated.session_history.len(),
    ))
}

struct LinkResolvedTargets {
    target_loc: Option<RexLocation>,
    raw_target_source: Option<String>,
    session_group_source: Option<String>,
    session_target_locs: Vec<RexLocation>,
}

fn enrich_cur_location(
    cur_loc: &mut RexLocation,
    wlists: &[(Option<RexSessionInfo>, RexWindowList)],
) {
    for (sinfo, wlist) in wlists {
        if cur_loc.session_label.is_none()
            && sinfo
                .as_ref()
                .is_some_and(|s| s.session_id == cur_loc.session_id)
        {
            cur_loc.session_label = sinfo.as_ref().and_then(|s| s.label.clone());
        }
        enrich_window_label(cur_loc, wlist);
    }
}

fn resolve_link_targets(
    host_opt: Option<&str>,
    cur_loc: &RexLocation,
    all_windows: Option<&[(Option<RexSessionInfo>, RexWindowList)]>,
    clean_target: Option<&str>,
    clean_session: Option<&str>,
) -> Result<LinkResolvedTargets, AideMemoError> {
    let mut target_loc = None;
    let mut raw_target_source = None;
    if let Some(query) = clean_target {
        if let Some(wlists) = all_windows {
            if let Some(found) = find_window_across_sessions(wlists, query, Some(cur_loc)) {
                target_loc = Some(found);
            } else if query.starts_with("rex-tab:") || query.starts_with("rex-session:") {
                raw_target_source = Some(query.to_string());
            } else {
                return Err(AideMemoError::InvalidInput(format!(
                    "no Rex tab matching {query:?}"
                )));
            }
        } else if query.starts_with("rex-tab:") || query.starts_with("rex-session:") {
            raw_target_source = Some(query.to_string());
        } else {
            query_rex_window_list(host_opt)?;
        }
    }

    let mut session_group_source = None;
    let mut session_target_locs = Vec::new();
    if let Some(squery) = clean_session {
        let sessions = query_rex_sessions(host_opt).unwrap_or_default();
        let sid = match_session(&sessions, squery)
            .map(|s| s.session_id.clone())
            .unwrap_or_else(|| squery.to_string());
        session_group_source = Some(format!("rex-session:{sid}"));
        if let Some(wlists) = all_windows {
            for (sinfo, wlist) in wlists {
                let w_sid = sinfo
                    .as_ref()
                    .map(|s| s.session_id.as_str())
                    .or(wlist.session_id.as_deref())
                    .unwrap_or_default();
                if w_sid == sid {
                    for win in &wlist.windows {
                        session_target_locs.push(window_to_location(
                            sinfo.as_ref(),
                            wlist,
                            win,
                            cur_loc,
                        ));
                    }
                }
            }
        }
    }
    Ok(LinkResolvedTargets {
        target_loc,
        raw_target_source,
        session_group_source,
        session_target_locs,
    })
}

struct LinkApplyContext<'a> {
    store_path: &'a Path,
    cur_key: &'a str,
    cur_source: &'a str,
    target_key: Option<&'a str>,
    target_source: Option<&'a str>,
    clean_group: Option<&'a str>,
}

fn apply_link_edges(
    registry: &mut super::topology::RexSessionRegistry,
    ctx: &LinkApplyContext<'_>,
    resolved: &LinkResolvedTargets,
) {
    for src in [
        ctx.target_source,
        resolved.raw_target_source.as_deref(),
        ctx.clean_group,
        resolved.session_group_source.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(cur_b) = registry.sessions.get_mut(ctx.cur_key) {
            push_linked_source(cur_b, src);
        }
    }
    if let Some(tkey) = ctx.target_key
        && let Some(target_b) = registry.sessions.get_mut(tkey)
    {
        push_linked_source(target_b, ctx.cur_source);
        if let Some(grp) = ctx.clean_group {
            push_linked_source(target_b, grp);
        }
    }
    if let Some(ref s_src) = resolved.session_group_source {
        for sloc in &resolved.session_target_locs {
            let skey = binding_key(sloc);
            ensure_tab_binding(registry, sloc, ctx.store_path, None);
            if let Some(sb) = registry.sessions.get_mut(&skey) {
                push_linked_source(sb, s_src);
                push_linked_source(sb, ctx.cur_source);
                if let Some(grp) = ctx.clean_group {
                    push_linked_source(sb, grp);
                }
            }
        }
    }
}

pub(super) fn run_link(
    store_path: &Path,
    group: Option<String>,
    session: Option<String>,
    host: Option<String>,
    target: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let clean_group = clean_opt(group.as_deref());
    let clean_session = clean_opt(session.as_deref());
    let clean_target = clean_opt(target.as_deref());
    if clean_group.is_none() && clean_target.is_none() && clean_session.is_none() {
        return Err(AideMemoError::InvalidInput(
            "pass TARGET_TAB, --session <SESSION>, and/or --group <SOURCE_ID>".into(),
        ));
    }
    let host_opt = clean_opt(host.as_deref()).or_else(|| env_nonempty("REX_HOST"));
    let registry_path = rex_sessions_path()?;
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let mut cur_loc = resolve_current_tab_location(&mut registry, host_opt.as_deref())?;
    let all_windows = query_all_rex_windows(host_opt.as_deref(), None, true).ok();
    if let Some(ref wlists) = all_windows {
        enrich_cur_location(&mut cur_loc, wlists);
    }

    let resolved = resolve_link_targets(
        host_opt.as_deref(),
        &cur_loc,
        all_windows.as_deref(),
        clean_target.as_deref(),
        clean_session.as_deref(),
    )?;

    let cur_key = binding_key(&cur_loc);
    let cur_source = ensure_tab_binding(&mut registry, &cur_loc, store_path, None).to_string();
    let target_key = resolved.target_loc.as_ref().map(binding_key);
    let target_source = resolved
        .target_loc
        .as_ref()
        .map(|tloc| ensure_tab_binding(&mut registry, tloc, store_path, None).to_string());

    apply_link_edges(
        &mut registry,
        &LinkApplyContext {
            store_path,
            cur_key: &cur_key,
            cur_source: &cur_source,
            target_key: target_key.as_deref(),
            target_source: target_source.as_deref(),
            clean_group: clean_group.as_deref(),
        },
        &resolved,
    );

    evict_if_needed(&mut registry);
    save_registry(&registry_path, &registry)?;
    let cur_linked = registry
        .sessions
        .get(&cur_key)
        .map(|b| b.linked_sources.clone())
        .unwrap_or_default();
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true,
                "current_key": cur_key,
                "current_source": cur_source,
                "target_key": target_key,
                "target_source": target_source.or(resolved.raw_target_source),
                "session_source": resolved.session_group_source,
                "group": clean_group,
                "linked_sources": cur_linked,
            }),
            "rex link",
        );
    }
    Ok(format!(
        "Linked tab {cur_key} (source={cur_source}; linked={})",
        cur_linked.join(",")
    ))
}

pub(super) fn run_unlink(
    all: bool,
    host: Option<String>,
    target: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let clean_target = clean_opt(target.as_deref());
    if !all && clean_target.is_none() {
        return Err(AideMemoError::InvalidInput(
            "pass TARGET_TAB or --all".into(),
        ));
    }
    let host_opt = clean_opt(host.as_deref()).or_else(|| env_nonempty("REX_HOST"));
    let registry_path = rex_sessions_path()?;
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let cur_loc = resolve_current_tab_location(&mut registry, host_opt.as_deref())?;
    let cur_key = binding_key(&cur_loc);
    let cur_source = registry
        .sessions
        .get(&cur_key)
        .and_then(|b| b.source_id.clone())
        .unwrap_or_else(|| default_tab_source(&cur_loc));

    let mut removed = 0usize;
    if all {
        let old_links = if let Some(b) = registry.sessions.get_mut(&cur_key) {
            b.updated_at = current_epoch_ms();
            std::mem::take(&mut b.linked_sources)
        } else {
            Vec::new()
        };
        removed = old_links.len();
        for (key, binding) in &mut registry.sessions {
            if key != &cur_key
                && binding
                    .source_id
                    .as_deref()
                    .is_some_and(|s| old_links.iter().any(|l| l == s))
            {
                binding.linked_sources.retain(|s| s != &cur_source);
                binding.updated_at = current_epoch_ms();
            }
        }
    } else if let Some(query) = clean_target {
        let resolved_target = query_all_rex_windows(host_opt.as_deref(), None, true)
            .ok()
            .and_then(|wlists| find_window_across_sessions(&wlists, &query, Some(&cur_loc)));
        let target_key = resolved_target.as_ref().map(binding_key);
        let target_source = resolved_target
            .as_ref()
            .and_then(|loc| {
                let key = binding_key(loc);
                registry
                    .sessions
                    .get(&key)
                    .and_then(|b| b.source_id.clone())
                    .or_else(|| Some(default_tab_source(loc)))
            })
            .unwrap_or(query);
        if let Some(cur_b) = registry.sessions.get_mut(&cur_key) {
            let before = cur_b.linked_sources.len();
            cur_b.linked_sources.retain(|s| s != &target_source);
            removed = before.saturating_sub(cur_b.linked_sources.len());
            cur_b.updated_at = current_epoch_ms();
        }
        if let Some(tkey) = target_key
            && let Some(target_b) = registry.sessions.get_mut(&tkey)
        {
            target_b.linked_sources.retain(|s| s != &cur_source);
            target_b.updated_at = current_epoch_ms();
        }
    }

    save_registry(&registry_path, &registry)?;
    if json {
        return Ok(
            serde_json::json!({ "ok": true, "removed": removed, "key": cur_key }).to_string(),
        );
    }
    Ok(format!("Unlinked {removed} source(s) from {cur_key}"))
}

pub fn resolve_rex_target_block(
    host: Option<&str>,
    rex_session: Option<&str>,
    rex_tab: Option<&str>,
    rex_block: Option<&str>,
) -> Result<String, AideMemoError> {
    if let Some(blk) = clean_opt(rex_block) {
        return Ok(blk);
    }
    if is_rex_disabled() {
        return Err(AideMemoError::InvalidInput(
            "Rex integration is disabled".into(),
        ));
    }
    let session_q = clean_opt(rex_session);
    let tab_q = clean_opt(rex_tab);
    if session_q.is_none() && tab_q.is_none() {
        return Err(AideMemoError::InvalidInput(
            "pass --block, --rex-tab, --rex-session, or configure rex_block".into(),
        ));
    }
    let all = session_q.is_none();
    let lists = query_all_rex_windows(host, session_q.as_deref(), all)?;
    if let Some(ref tq) = tab_q {
        for (_, wl) in &lists {
            if let Some(win) = match_window(wl, tq)
                && let Some(blk) = window_primary_block(win)
            {
                return Ok(blk);
            }
        }
        return Err(AideMemoError::InvalidInput(format!(
            "no live Rex tab/block matching {tq:?}"
        )));
    }
    for (_, wl) in &lists {
        if let Some(aw) = wl.active_window_id.as_deref()
            && let Some(win) = wl.windows.iter().find(|w| w.window_id == aw)
            && let Some(blk) = window_primary_block(win)
        {
            return Ok(blk);
        }
        if let Some(blk) = wl.windows.iter().find_map(window_primary_block) {
            return Ok(blk);
        }
    }
    Err(AideMemoError::InvalidInput(format!(
        "no live Rex block found in session {:?}",
        session_q.unwrap_or_default()
    )))
}

fn push_linked_source(binding: &mut RexSessionBinding, source: &str) {
    let clean = source.trim();
    if clean.is_empty()
        || binding.source_id.as_deref() == Some(clean)
        || binding.linked_sources.iter().any(|s| s == clean)
    {
        return;
    }
    binding.linked_sources.push(clean.to_string());
    binding.updated_at = current_epoch_ms();
}

fn window_primary_block(win: &RexWindowInfo) -> Option<String> {
    clean_opt(win.focused_block_id.as_deref()).or_else(|| {
        win.layers
            .iter()
            .flat_map(|l| l.blocks.iter())
            .find_map(|b| clean_opt(b.block_id.as_deref()))
    })
}

fn window_host_id(win: &RexWindowInfo) -> Option<String> {
    win.layers
        .iter()
        .flat_map(|l| l.blocks.iter())
        .find_map(|b| clean_opt(b.host_id.as_deref()))
}

fn enrich_window_label(loc: &mut RexLocation, wlist: &RexWindowList) {
    if loc.window_label.is_some() {
        return;
    }
    if let Some(wid) = loc.window_id.as_deref()
        && let Some(win) = wlist.windows.iter().find(|w| w.window_id == wid)
    {
        loc.window_label = win.label.clone();
    }
}

fn match_session<'a>(sessions: &'a [RexSessionInfo], query: &str) -> Option<&'a RexSessionInfo> {
    sessions
        .iter()
        .find(|s| s.session_id == query)
        .or_else(|| sessions.iter().find(|s| s.session_id.ends_with(query)))
        .or_else(|| {
            sessions.iter().find(|s| {
                s.label
                    .as_deref()
                    .is_some_and(|l| l.eq_ignore_ascii_case(query))
            })
        })
}

fn match_window<'a>(wlist: &'a RexWindowList, query: &str) -> Option<&'a RexWindowInfo> {
    wlist
        .windows
        .iter()
        .find(|w| w.window_id == query)
        .or_else(|| wlist.windows.iter().find(|w| w.window_id.ends_with(query)))
        .or_else(|| {
            wlist.windows.iter().find(|w| {
                w.label
                    .as_deref()
                    .is_some_and(|l| l.eq_ignore_ascii_case(query))
            })
        })
}

fn find_window_across_sessions(
    wlists: &[(Option<RexSessionInfo>, RexWindowList)],
    query: &str,
    fallback: Option<&RexLocation>,
) -> Option<RexLocation> {
    let default_fb = RexLocation::default();
    let fb = fallback.unwrap_or(&default_fb);
    if let Some((sess_q, tab_q)) = query.split_once(':')
        && !query.starts_with("window:")
        && !query.starts_with("rex-")
    {
        for (sinfo, wlist) in wlists {
            let sid = sinfo
                .as_ref()
                .map(|s| s.session_id.as_str())
                .or(wlist.session_id.as_deref())
                .unwrap_or_default();
            let slabel = sinfo
                .as_ref()
                .and_then(|s| s.label.as_deref())
                .or(wlist.label.as_deref());
            let sess_matches = sid == sess_q
                || sid.ends_with(sess_q)
                || slabel.is_some_and(|l| l.eq_ignore_ascii_case(sess_q));
            if sess_matches && let Some(win) = match_window(wlist, tab_q) {
                return Some(window_to_location(sinfo.as_ref(), wlist, win, fb));
            }
        }
    }
    for (sinfo, wlist) in wlists {
        if let Some(win) = match_window(wlist, query) {
            return Some(window_to_location(sinfo.as_ref(), wlist, win, fb));
        }
    }
    None
}

fn window_to_location(
    sinfo: Option<&RexSessionInfo>,
    wlist: &RexWindowList,
    win: &RexWindowInfo,
    fallback: &RexLocation,
) -> RexLocation {
    RexLocation {
        session_id: sinfo
            .map(|s| s.session_id.clone())
            .or_else(|| wlist.session_id.clone())
            .unwrap_or_else(|| fallback.session_id.clone()),
        session_label: sinfo
            .and_then(|s| s.label.clone())
            .or_else(|| wlist.label.clone()),
        host_id: window_host_id(win).or_else(|| fallback.host_id.clone()),
        window_id: Some(win.window_id.clone()),
        window_label: win.label.clone(),
        block_id: window_primary_block(win),
    }
}
