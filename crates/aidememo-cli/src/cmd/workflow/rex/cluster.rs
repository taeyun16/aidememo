//! Multi-host Rex cluster management: Primary/Client topology, host resource probing, and offload tunnels.

use super::topology::{is_rex_disabled, query_rex_location, rex_binary, rex_home_dir, run_rex_cmd};
use crate::cmd::{auth, internal_err};
use crate::rex_tty::{clean_opt, env_nonempty, scrub_command, write_atomic};
use crate::to_pretty_json;
use aidememo_core::{AideMemoError, Config};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// A loopback URL can be a Rex reverse forward. Establishing the relay alone
// can take over 600 ms, even with a healthy Primary on the other end.
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const PROMOTE_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const TUNNEL_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

pub struct JoinRequest {
    pub url: Option<String>,
    pub rex_host: Option<String>,
    pub port: Option<u16>,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub tunnel: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostSelection {
    pub host: String,
    pub is_local: bool,
    pub reason: String,
    pub report: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct RemoteOffloadEndpoint {
    pub primary_url: String,
    pub remote_token_file: String,
    pub tunnel_started: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HostCapacity {
    label: String,
    host_id: Option<String>,
    endpoint: Option<String>,
    is_local: bool,
    reachable: bool,
    cpu_cores: Option<usize>,
    load_avg_1m: Option<f64>,
    avail_ram_mb: Option<u64>,
    session_count: usize,
    pane_count: usize,
    spare_score: f64,
    detail: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct MetricOverrideEntry {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    is_local: Option<bool>,
    #[serde(default)]
    reachable: Option<bool>,
    #[serde(default)]
    cpu_cores: Option<usize>,
    #[serde(default)]
    load_avg_1m: Option<f64>,
    #[serde(default)]
    avail_ram_mb: Option<u64>,
    #[serde(default)]
    session_count: Option<usize>,
    #[serde(default)]
    pane_count: Option<usize>,
}

fn configured_primary(config: &Config) -> Option<String> {
    env_nonempty("AIDEMEMO_PRIMARY_URL")
        .or_else(|| {
            config
                .rex
                .role
                .eq_ignore_ascii_case("client")
                .then(|| config.rex.primary_url.trim().to_string())
        })
        .map(|url| url.trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
}

pub fn active_primary_endpoint(config: &Config) -> Option<String> {
    if is_offline() {
        return None;
    }
    let url = configured_primary(config)?;
    probe_health_url(&url, resolve_token_for_url(&url).as_deref()).then_some(url)
}

/// Keep the ledger target even when the server is asleep. The worker can
/// supply its own token file and will contact this endpoint directly.
pub(crate) fn handoff_target(
    config: &Config,
    required: bool,
) -> Result<Option<String>, AideMemoError> {
    let offline = is_offline();
    if !offline && let Some(url) = configured_primary(config) {
        return Ok(Some(url));
    }
    if required || (!offline && config.rex.role.eq_ignore_ascii_case("client")) {
        return Err(AideMemoError::InvalidInput(
            "this operation requires an online Primary".into(),
        ));
    }
    Ok(None)
}

/// Session results must reach the same store as their assignment. A batch
/// containing even one session-bound item must stay together.
pub(crate) fn is_session_fact(tool: &str, args: &serde_json::Value) -> bool {
    let has_session = |value: &serde_json::Value| {
        value["session_id"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    };
    match tool {
        "aidememo_fact_add" => has_session(args),
        "aidememo_fact_add_many" => {
            has_session(args)
                || args["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(has_session))
        }
        _ => false,
    }
}

pub(crate) fn session_primary(
    config: &Config,
    required: bool,
) -> Result<Option<String>, AideMemoError> {
    let target = handoff_target(config, required)?;
    if let Some(url) = &target
        && !probe_health_url(url, resolve_token_for_url(url).as_deref())
    {
        return Err(AideMemoError::InvalidInput(
            "Primary unavailable, no local fallback for this session operation".into(),
        ));
    }
    Ok(target)
}

pub(crate) fn resolve_token_for_url(url: &str) -> Option<String> {
    env_nonempty("AIDEMEMO_MCP_AUTH_TOKEN")
        .or_else(|| {
            env_nonempty("AIDEMEMO_PRIMARY_TOKEN_FILE")
                .and_then(|p| auth::read_token_file(Path::new(&p)).ok())
        })
        .or_else(|| auth::load_token_for(url))
}

pub fn count_rex_hosts() -> usize {
    if is_rex_disabled() {
        return 0;
    }
    query_rex_hosts().map(|hosts| hosts.len()).unwrap_or(0)
}

pub fn collect_hosts_probe_json(config: &Config, probe: bool) -> serde_json::Value {
    build_hosts_report(config, probe).0
}

pub fn select_best_rex_host(prefer_peer: bool) -> Result<HostSelection, AideMemoError> {
    let config = Config::load().unwrap_or_default();
    let (report, capacities) = build_hosts_report(&config, true);
    let local = capacities.iter().find(|c| c.is_local);
    let best_peer = capacities
        .iter()
        .filter(|c| !c.is_local && c.reachable)
        .max_by(|a, b| a.spare_score.total_cmp(&b.spare_score));

    if let Some(peer) = best_peer {
        let local_overloaded = local.is_some_and(is_capacity_strained);
        let peer_better = local.is_none_or(|l| peer.spare_score > l.spare_score);
        if prefer_peer || local_overloaded || peer_better {
            let reason = if local_overloaded {
                format!("local host strained; selected spare peer {}", peer.label)
            } else {
                format!(
                    "selected reachable peer {} (score {:.1})",
                    peer.label, peer.spare_score
                )
            };
            return Ok(HostSelection {
                host: peer.label.clone(),
                is_local: false,
                reason,
                report,
            });
        }
    }

    let local_reason = match (local, best_peer) {
        (Some(l), None) => format!(
            "no reachable peer host; using local (score {:.1})",
            l.spare_score
        ),
        (Some(l), Some(p)) => format!(
            "local capacity ({:.1}) exceeds peer {} ({:.1})",
            l.spare_score, p.label, p.spare_score
        ),
        _ => "using local host".to_string(),
    };
    Ok(HostSelection {
        host: local
            .map(|l| l.label.clone())
            .unwrap_or_else(|| "local".to_string()),
        is_local: true,
        reason: local_reason,
        report,
    })
}

pub fn prepare_remote_offload_endpoint(
    store_path: &Path,
    config: &Config,
    remote_host: &str,
) -> Result<RemoteOffloadEndpoint, AideMemoError> {
    let port = resolve_primary_port(config);
    let token_path = rex_home_dir()?.join(".aidememo/primary.token");
    let token = ensure_primary_token(&token_path)?;
    let local_url = format!("http://127.0.0.1:{port}");
    save_url_token(&local_url, &token)?;

    if !probe_health_url(&local_url, Some(&token)) {
        let mut child = spawn_primary_server(
            store_path,
            &config.store.backend,
            port,
            "127.0.0.1",
            &token_path,
        )?;
        wait_for_health(
            &local_url,
            Some(&token),
            Some(&mut child),
            PROMOTE_WAIT_TIMEOUT,
        )?;
    }

    let rex_bin = rex_binary();
    let remote_token_name = "aidememo-offload.token";
    let remote_dest = format!(":{remote_token_name}");
    run_rex_cmd(
        &rex_bin,
        Some(remote_host),
        &["cp", &token_path.display().to_string(), &remote_dest],
        "rex cp offload token",
    )?;

    let spec = format!("127.0.0.1:{port}:127.0.0.1:{port}");
    spawn_rex_forward(&rex_bin, remote_host, "-R", &spec)?;
    std::thread::sleep(Duration::from_millis(200));

    Ok(RemoteOffloadEndpoint {
        primary_url: local_url,
        remote_token_file: format!("~/{remote_token_name}"),
        tunnel_started: true,
    })
}

pub(super) fn run_hosts(config: &Config, probe: bool, json: bool) -> Result<String, AideMemoError> {
    let (report, capacities) = build_hosts_report(config, probe);
    if json {
        return to_pretty_json(&report, "rex hosts");
    }
    let mut out = format!(
        "role: {}\ntab_isolation: {}\nhost_id: {}\nprimary_url: {}\nprimary_rex_host: {}\npeer_hosts: {}\nrecommended_topology: {}",
        config.rex.role,
        config.rex.tab_isolation,
        nonempty_or_dash(&config.rex.host_id),
        nonempty_or_dash(&config.rex.primary_url),
        nonempty_or_dash(&config.rex.primary_rex_host),
        report["peer_hosts"].as_u64().unwrap_or(0),
        report["recommended_topology"].as_str().unwrap_or("local"),
    );
    if !capacities.is_empty() {
        out.push_str(
            "\n\nHOST  LOCAL  REACHABLE  CPU  LOAD  RAM_MB  SESSIONS  PANES  SCORE  DETAIL",
        );
        for cap in &capacities {
            out.push_str(&format!(
                "\n{}  {}  {}  {}  {}  {}  {}  {}  {:.1}  {}",
                cap.label,
                cap.is_local,
                cap.reachable,
                cap.cpu_cores
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into()),
                cap.load_avg_1m
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                cap.avail_ram_mb
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into()),
                cap.session_count,
                cap.pane_count,
                cap.spare_score,
                cap.detail,
            ));
        }
        if let Some(best) = report["recommended_offload_host"].as_str() {
            out.push_str(&format!("\nrecommended_offload_host: {best}"));
        }
    }
    Ok(out)
}

fn build_hosts_report(config: &Config, probe: bool) -> (serde_json::Value, Vec<HostCapacity>) {
    let local = if is_rex_disabled() {
        None
    } else {
        query_rex_location(env_nonempty("REX_HOST").as_deref()).ok()
    };
    let (hosts, hosts_error) = if is_rex_disabled() {
        (Vec::new(), Some("Rex integration disabled".to_string()))
    } else {
        match query_rex_hosts() {
            Ok(list) => (list, None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        }
    };
    let local_host_id = local
        .as_ref()
        .and_then(|l| l.host_id.as_deref())
        .or_else(|| (!config.rex.host_id.trim().is_empty()).then_some(config.rex.host_id.trim()));
    let peer_count = count_peer_hosts(&hosts, local_host_id);
    let recommended_topology = if peer_count == 0 {
        "local"
    } else {
        "primary_client"
    };

    let capacities = if probe {
        collect_host_capacities(local_host_id, &hosts)
    } else {
        Vec::new()
    };
    let recommended_offload = capacities
        .iter()
        .filter(|c| c.reachable)
        .max_by(|a, b| a.spare_score.total_cmp(&b.spare_score))
        .map(|c| c.label.clone());

    let json = serde_json::json!({
        "local_host": local,
        "hosts": hosts,
        "peer_hosts": peer_count,
        "hosts_error": hosts_error,
        "role": config.rex.role,
        "tab_isolation": config.rex.tab_isolation,
        "host_id": config.rex.host_id,
        "primary_url": config.rex.primary_url,
        "primary_rex_host": config.rex.primary_rex_host,
        "recommended_topology": recommended_topology,
        "recommended_offload_host": recommended_offload,
        "capacities": capacities,
    });
    (json, capacities)
}

fn collect_host_capacities(
    local_host_id: Option<&str>,
    hosts: &[serde_json::Value],
) -> Vec<HostCapacity> {
    let overrides = load_metric_overrides();
    let mut out = Vec::new();
    out.push(collect_local_capacity(local_host_id, &overrides));

    let reachability = if !is_rex_disabled() && !hosts.is_empty() {
        query_hosts_check()
    } else {
        HashMap::new()
    };

    for entry in hosts {
        let host_obj = entry.get("host").unwrap_or(entry);
        let id = host_obj
            .get("host_id")
            .or_else(|| host_obj.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let is_local_flag = entry
            .get("is_local")
            .or_else(|| entry.get("local"))
            .and_then(|v| v.as_bool())
            == Some(true)
            || local_host_id.is_some_and(|lid| id.as_deref() == Some(lid));
        if is_local_flag {
            continue;
        }
        let endpoint = host_obj
            .get("endpoints")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .or_else(|| host_obj.get("address").and_then(|v| v.as_str()))
            .map(str::to_string);
        let label = host_obj
            .get("label")
            .or_else(|| host_obj.get("name"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| endpoint.clone())
            .or_else(|| id.clone())
            .unwrap_or_else(|| "peer".to_string());

        let (reachable, status_detail) = match reachability
            .get(&label)
            .or_else(|| id.as_ref().and_then(|hid| reachability.get(hid)))
        {
            Some((r, det)) => (*r, det.clone()),
            None => (true, "unverified".to_string()),
        };

        let mut cap = HostCapacity {
            label: label.clone(),
            host_id: id,
            endpoint,
            is_local: false,
            reachable,
            detail: status_detail,
            ..Default::default()
        };
        if reachable && overrides.is_empty() && !is_rex_disabled() {
            let (sc, pc) = count_host_sessions_and_panes(Some(&label));
            cap.session_count = sc;
            cap.pane_count = pc;
        }
        apply_metric_override(&mut cap, &overrides);
        cap.spare_score = compute_spare_score(&cap);
        out.push(cap);
    }
    out
}

fn collect_local_capacity(
    local_host_id: Option<&str>,
    overrides: &[MetricOverrideEntry],
) -> HostCapacity {
    let cpu_cores = std::thread::available_parallelism().map(|n| n.get()).ok();
    let load_avg_1m = read_local_loadavg_1m();
    let avail_ram_mb = read_local_avail_ram_mb();
    let (session_count, pane_count) = if is_rex_disabled() {
        (0, 0)
    } else {
        count_host_sessions_and_panes(None)
    };
    let mut cap = HostCapacity {
        label: "local".to_string(),
        host_id: local_host_id.map(str::to_string),
        endpoint: Some("local".to_string()),
        is_local: true,
        reachable: true,
        cpu_cores,
        load_avg_1m,
        avail_ram_mb,
        session_count,
        pane_count,
        spare_score: 0.0,
        detail: "local".to_string(),
    };
    apply_metric_override(&mut cap, overrides);
    cap.spare_score = compute_spare_score(&cap);
    cap
}

fn load_metric_overrides() -> Vec<MetricOverrideEntry> {
    let Some(raw) = env_nonempty("AIDEMEMO_REX_HOST_METRICS_JSON") else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let items = if val.is_array() {
        val
    } else if let Some(arr) = val.get("hosts").cloned() {
        arr
    } else {
        return Vec::new();
    };
    serde_json::from_value(items).unwrap_or_default()
}

fn apply_metric_override(cap: &mut HostCapacity, overrides: &[MetricOverrideEntry]) {
    let matched = overrides.iter().find(|entry| {
        (cap.is_local && entry.is_local == Some(true))
            || entry.label.as_deref() == Some(cap.label.as_str())
            || entry.host.as_deref() == Some(cap.label.as_str())
            || cap.endpoint.as_deref().is_some_and(|e| {
                entry.host.as_deref() == Some(e) || entry.label.as_deref() == Some(e)
            })
    });
    let Some(ov) = matched else {
        return;
    };
    if let Some(r) = ov.reachable {
        cap.reachable = r;
    }
    if ov.cpu_cores.is_some() {
        cap.cpu_cores = ov.cpu_cores;
    }
    if ov.load_avg_1m.is_some() {
        cap.load_avg_1m = ov.load_avg_1m;
    }
    if ov.avail_ram_mb.is_some() {
        cap.avail_ram_mb = ov.avail_ram_mb;
    }
    if let Some(sc) = ov.session_count {
        cap.session_count = sc;
    }
    if let Some(pc) = ov.pane_count {
        cap.pane_count = pc;
    }
    cap.detail = "telemetry_override".to_string();
}

fn compute_spare_score(cap: &HostCapacity) -> f64 {
    if !cap.reachable {
        return -1000.0;
    }
    let cpu_headroom = match (cap.cpu_cores, cap.load_avg_1m) {
        (Some(cores), Some(load)) => (cores as f64 - load).max(0.0) * 12.0,
        (Some(cores), None) => cores as f64 * 8.0,
        _ => 60.0,
    };
    let ram_bonus = cap
        .avail_ram_mb
        .map(|mb| (mb.min(16_384) as f64) / 512.0)
        .unwrap_or(16.0);
    let congestion_penalty = (cap.pane_count as f64) * 2.0 + (cap.session_count as f64) * 1.5;
    let strain_penalty = if is_capacity_strained(cap) { 80.0 } else { 0.0 };
    (cpu_headroom + ram_bonus - congestion_penalty - strain_penalty).max(0.0)
}

fn is_capacity_strained(cap: &HostCapacity) -> bool {
    let high_cpu = matches!(
        (cap.cpu_cores, cap.load_avg_1m),
        (Some(cores), Some(load)) if cores > 0 && load >= (cores as f64) * 0.85
    );
    let low_ram = cap.avail_ram_mb.is_some_and(|mb| mb < 1024);
    high_cpu || low_ram
}

fn count_host_sessions_and_panes(host: Option<&str>) -> (usize, usize) {
    let Ok(lists) = super::sessions::query_all_rex_windows(host, None, true) else {
        return (0, 0);
    };
    let sessions = lists.len();
    let panes: usize = lists
        .iter()
        .flat_map(|(_, wl)| wl.windows.iter())
        .flat_map(|w| w.layers.iter())
        .map(|l| l.blocks.len())
        .sum();
    (sessions, panes)
}

fn query_hosts_check() -> HashMap<String, (bool, String)> {
    let mut map = HashMap::new();
    let Ok(stdout) = run_rex_cmd(
        &rex_binary(),
        None,
        &["--timeout", "3s", "hosts", "check", "--json"],
        "rex hosts check",
    ) else {
        return map;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(stdout.trim()) else {
        return map;
    };
    let Some(items) = parsed.get("hosts").and_then(|v| v.as_array()) else {
        return map;
    };
    for item in items {
        let status = item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let reachable = status == "reachable";
        if let Some(label) = item.get("label").and_then(|v| v.as_str()) {
            map.insert(label.to_string(), (reachable, status.clone()));
        }
        if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
            map.insert(id.to_string(), (reachable, status));
        }
    }
    map
}

fn read_local_loadavg_1m() -> Option<f64> {
    if let Ok(raw) = std::fs::read_to_string("/proc/loadavg")
        && let Some(first) = raw.split_whitespace().next()
        && let Ok(val) = first.parse::<f64>()
    {
        return Some(val);
    }
    let out = Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse::<f64>().ok())
}

fn read_local_avail_ram_mb() -> Option<u64> {
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:")
                && let Some(kb_str) = rest.split_whitespace().next()
                && let Ok(kb) = kb_str.parse::<u64>()
            {
                return Some(kb / 1024);
            }
        }
    }
    let out = Command::new("vm_stat").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let page_size = text
        .lines()
        .find_map(|l| {
            let marker = "page size of ";
            let start = l.find(marker)? + marker.len();
            l[start..].split_whitespace().next()?.parse::<u64>().ok()
        })
        .unwrap_or(16384);
    let mut free_pages = 0u64;
    for line in text.lines() {
        if (line.starts_with("Pages free:")
            || line.starts_with("Pages inactive:")
            || line.starts_with("Pages speculative:")
            || line.starts_with("Pages purgeable:"))
            && let Some(num) = line.split(':').nth(1)
            && let Ok(pages) = num.trim().trim_end_matches('.').parse::<u64>()
        {
            free_pages += pages;
        }
    }
    (free_pages > 0).then(|| (free_pages.saturating_mul(page_size)) / (1024 * 1024))
}

pub(super) fn run_promote(
    store_path: &Path,
    mut config: Config,
    port: Option<u16>,
    bind: Option<String>,
    rex_host: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let port = port.unwrap_or(3030);
    let bind = clean_opt(bind.as_deref()).unwrap_or_else(|| "127.0.0.1".to_string());
    let token_path = rex_home_dir()?.join(".aidememo/primary.token");
    let token = ensure_primary_token(&token_path)?;

    let probe_host = if bind == "0.0.0.0" || bind == "::" {
        "127.0.0.1"
    } else {
        bind.as_str()
    };
    let probe_url = format!("http://{probe_host}:{port}");
    let loopback_url = format!("http://127.0.0.1:{port}");
    save_url_token(&loopback_url, &token)?;
    if probe_url != loopback_url {
        save_url_token(&probe_url, &token)?;
    }

    config.rex.role = "primary".to_string();
    if config.rex.host_id.trim().is_empty()
        && let Ok(loc) = query_rex_location(env_nonempty("REX_HOST").as_deref())
        && let Some(hid) = loc.host_id
    {
        config.rex.host_id = hid;
    }
    config.save()?;

    let mut started_server = false;
    let mut healthy = probe_health_url(&probe_url, Some(&token));
    if !healthy {
        let mut child =
            spawn_primary_server(store_path, &config.store.backend, port, &bind, &token_path)?;
        started_server = true;
        healthy = wait_for_health(
            &probe_url,
            Some(&token),
            Some(&mut child),
            PROMOTE_WAIT_TIMEOUT,
        )?;
    }

    let advertised_host =
        clean_opt(rex_host.as_deref()).unwrap_or_else(|| "<primary-rex-host>".to_string());
    let join_command = format!(
        "aidememo rex join --rex-host {advertised_host} --port {port} --tunnel --token-file {}",
        token_path.display()
    );
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true,
                "role": config.rex.role,
                "host_id": config.rex.host_id,
                "bind": bind,
                "port": port,
                "url": probe_url,
                "token_file": token_path.display().to_string(),
                "started": started_server,
                "healthy": healthy,
                "join_command": join_command,
            }),
            "rex promote",
        );
    }
    Ok(format!(
        "Promoted node to Primary ({probe_url}, healthy={healthy})\nToken file: {}\nClient join:\n  {join_command}",
        token_path.display()
    ))
}

pub(super) fn run_join(
    mut config: Config,
    req: JoinRequest,
    json: bool,
) -> Result<String, AideMemoError> {
    let port = req.port.unwrap_or(3030);
    let rex_host = clean_opt(req.rex_host.as_deref());
    let resolved_url = match clean_opt(req.url.as_deref()) {
        Some(raw) => raw.trim_end_matches('/').to_string(),
        None if req.tunnel || rex_host.is_some() => format!("http://127.0.0.1:{port}"),
        None => {
            return Err(AideMemoError::InvalidInput(
                "pass --url <URL> or --rex-host <HOST> [--tunnel]".into(),
            ));
        }
    };
    if resolved_url.chars().any(char::is_whitespace)
        || !(resolved_url.starts_with("http://") || resolved_url.starts_with("https://"))
    {
        return Err(AideMemoError::InvalidInput(
            "primary URL must be an absolute http:// or https:// URL without whitespace".into(),
        ));
    }

    let provided_token = match (req.token, req.token_file) {
        (Some(_), Some(_)) => {
            return Err(AideMemoError::InvalidInput(
                "pass --token OR --token-file, not both".into(),
            ));
        }
        (Some(t), None) => clean_opt(Some(&t))
            .ok_or_else(|| AideMemoError::InvalidInput("--token must not be empty".into()))
            .map(Some)?,
        (None, Some(path)) => Some(auth::read_token_file(&path)?),
        (None, None) => env_nonempty("AIDEMEMO_MCP_AUTH_TOKEN"),
    };
    if let Some(ref tok) = provided_token {
        save_url_token(&resolved_url, tok)?;
    }
    let effective_token = provided_token.or_else(|| auth::load_token_for(&resolved_url));

    config.rex.role = "client".to_string();
    config.rex.primary_url = resolved_url.clone();
    config.rex.primary_rex_host = rex_host.clone().unwrap_or_default();
    config.save()?;

    let mut tunnel_started = false;
    if req.tunnel {
        let host = rex_host.as_deref().ok_or_else(|| {
            AideMemoError::InvalidInput("--tunnel requires --rex-host <HOST>".into())
        })?;
        let spec = format!("127.0.0.1:{port}:127.0.0.1:{port}");
        spawn_rex_forward(&rex_binary(), host, "-L", &spec)?;
        tunnel_started = true;
        let _ = wait_for_health(
            &resolved_url,
            effective_token.as_deref(),
            None,
            TUNNEL_WAIT_TIMEOUT,
        );
    }

    let primary_reachable = probe_health_url(&resolved_url, effective_token.as_deref());
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true,
                "role": config.rex.role,
                "primary_url": config.rex.primary_url,
                "primary_rex_host": config.rex.primary_rex_host,
                "tunnel_started": tunnel_started,
                "primary_reachable": primary_reachable,
            }),
            "rex join",
        );
    }
    Ok(format!(
        "Joined Primary at {} (rex_host={}, reachable={primary_reachable})",
        config.rex.primary_url,
        nonempty_or_dash(&config.rex.primary_rex_host)
    ))
}

pub(super) fn run_leave(mut config: Config, json: bool) -> Result<String, AideMemoError> {
    config.rex.role = "local".to_string();
    config.rex.primary_url.clear();
    config.rex.primary_rex_host.clear();
    config.save()?;
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true,
                "role": config.rex.role,
                "primary_url": config.rex.primary_url,
                "primary_rex_host": config.rex.primary_rex_host,
            }),
            "rex leave",
        );
    }
    Ok("Reset rex.role to local and cleared Primary endpoint.".to_string())
}

fn resolve_primary_port(config: &Config) -> u16 {
    config
        .rex
        .primary_url
        .trim()
        .rsplit(':')
        .next()
        .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(3030)
}

fn wait_for_health(
    url: &str,
    token: Option<&str>,
    mut child: Option<&mut std::process::Child>,
    timeout: Duration,
) -> Result<bool, AideMemoError> {
    let deadline = Instant::now() + timeout;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        if remaining.is_zero() {
            break;
        }
        if probe_health_with_timeout(url, token, remaining.min(HEALTH_PROBE_TIMEOUT)) {
            return Ok(true);
        }
        if let Some(ref mut ch) = child
            && let Ok(Some(status)) = ch.try_wait()
        {
            return Err(AideMemoError::Internal(format!(
                "primary mcp-serve exited prematurely with {status}"
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(false)
}

fn ensure_primary_token(token_path: &Path) -> Result<String, AideMemoError> {
    if token_path.exists()
        && let Ok(existing) = auth::read_token_file(token_path)
    {
        return Ok(existing);
    }
    let token = format!(
        "{}{}",
        aidememo_core::ulid::Ulid::new(),
        aidememo_core::ulid::Ulid::new()
    );
    write_atomic(token_path, format!("{token}\n").as_bytes())
        .map_err(|e| internal_err(&format!("write {}", token_path.display()), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(token_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(token)
}

fn save_url_token(url: &str, token: &str) -> Result<(), AideMemoError> {
    auth::run_auth(auth::AuthSub::Login {
        profile: None,
        project_id: None,
        token: Some(token.to_string()),
        token_file: None,
        url: url.to_string(),
    })?;
    Ok(())
}

fn spawn_primary_server(
    store_path: &Path,
    backend: &str,
    port: u16,
    bind: &str,
    token_path: &Path,
) -> Result<std::process::Child, AideMemoError> {
    let exe = std::env::current_exe().map_err(|e| internal_err("current_exe", e))?;
    let mut cmd = Command::new(exe);
    scrub_command(&mut cmd);
    cmd.arg("--store")
        .arg(store_path)
        .arg("--backend")
        .arg(backend)
        .args(["mcp-serve", "--port"])
        .arg(port.to_string())
        .args(["--bind", bind, "--auth-token-file"])
        .arg(token_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|e| internal_err("spawn primary mcp-serve", e))
}

fn spawn_rex_forward(
    rex_bin: &str,
    rex_host: &str,
    direction_flag: &str,
    spec: &str,
) -> Result<(), AideMemoError> {
    let mut cmd = Command::new(rex_bin);
    scrub_command(&mut cmd);
    cmd.args(["-S", rex_host, "forward", "new", direction_flag, spec])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|e| internal_err("spawn rex forward tunnel", e))?;
    Ok(())
}

fn query_rex_hosts() -> Result<Vec<serde_json::Value>, AideMemoError> {
    let stdout = run_rex_cmd(&rex_binary(), None, &["hosts", "--json"], "rex hosts")?;
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|e| internal_err("parse `rex hosts --json`", e))?;
    let list = match parsed {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(ref map) => map
            .get("hosts")
            .or_else(|| map.get("peers"))
            .or_else(|| map.get("items"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    Ok(list)
}

fn count_peer_hosts(hosts: &[serde_json::Value], local_host_id: Option<&str>) -> usize {
    hosts
        .iter()
        .filter(|entry| {
            let is_local_flag = entry
                .get("is_local")
                .or_else(|| entry.get("local"))
                .and_then(|v| v.as_bool())
                == Some(true);
            let same_id = local_host_id.is_some_and(|lid| {
                entry
                    .get("host_id")
                    .or_else(|| entry.get("id"))
                    .and_then(|v| v.as_str())
                    == Some(lid)
            });
            !is_local_flag && !same_id
        })
        .count()
}

fn probe_health_url(base_url: &str, token: Option<&str>) -> bool {
    probe_health_with_timeout(base_url, token, HEALTH_PROBE_TIMEOUT)
}

fn probe_health_with_timeout(base_url: &str, token: Option<&str>, timeout: Duration) -> bool {
    let endpoint = format!("{}/health", base_url.trim_end_matches('/'));
    let mut req = ureq::get(&endpoint).timeout(timeout);
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    req.call().is_ok_and(|resp| resp.status() == 200)
}

fn is_offline() -> bool {
    env_nonempty("AIDEMEMO_OFFLINE").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn nonempty_or_dash(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.is_empty() { "-" } else { trimmed }
}
