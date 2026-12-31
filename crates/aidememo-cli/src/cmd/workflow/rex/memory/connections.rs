//! Local Rex agent metadata. No terminal contents, argv or environment inspection.
use super::watcher;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Turn {
    Working,
    Idle,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Agent {
    pub block_id: String,
    pub session_id: String,
    pub agent: String,
    pub pid: u32,
    pub turn: Turn,
    #[serde(skip)]
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Image {
    Current,
    Different,
    Unobserved,
    Unknown,
}

impl Image {
    fn needs_review(self) -> bool {
        matches!(self, Self::Different | Self::Unobserved)
    }
}

type Identity = (u64, u64);
fn identity(path: &Path) -> Option<Identity> {
    let stat = fs::metadata(path).ok()?;
    Some((stat.dev(), stat.ino()))
}

#[cfg(any(target_os = "macos", test))]
fn mapped_files(data: &str) -> HashMap<u32, Identity> {
    let (mut pid, mut dev, mut inode) = (None, None, None);
    let mut found = HashMap::new();
    for field in data.lines() {
        if let Some(p) = field.strip_prefix('p') {
            pid = p.parse().ok();
            dev = None;
            inode = None;
        } else if field.starts_with('f') {
            dev = None;
            inode = None;
        } else if let Some(d) = field.strip_prefix('D') {
            dev = d
                .strip_prefix("0x")
                .map_or_else(|| d.parse().ok(), |hex| u64::from_str_radix(hex, 16).ok());
        } else if let Some(i) = field.strip_prefix('i') {
            inode = i.parse().ok();
        } else if let Some(file) = field.strip_prefix('n')
            && Path::new(file)
                .file_name()
                .is_some_and(|name| name == "aidememo")
            && let (Some(p), Some(d), Some(i)) = (pid, dev, inode)
        {
            found.entry(p).or_insert((d, i));
        }
    }
    found
}

fn images(pids: &[u32]) -> HashMap<u32, Identity> {
    if pids.is_empty() {
        return HashMap::new();
    }
    #[cfg(target_os = "macos")]
    {
        let ids = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        // One process may exit mid-scan. Keep the other valid rows.
        Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-p", &ids, "-d", "txt", "-FDin"])
            .output()
            .map(|out| mapped_files(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    pids.iter()
        .filter_map(|pid| identity(Path::new(&format!("/proc/{pid}/exe"))).map(|v| (*pid, v)))
        .collect()
}

#[derive(Default)]
struct Inventory {
    review: super::review::Pending,
    programs: HashMap<u32, String>,
    children: HashMap<u32, Vec<u32>>,
    mapped: HashMap<u32, Identity>,
    installed: Option<Identity>,
}

impl Inventory {
    fn read() -> Self {
        let mut data = Self::default();
        let Ok(out) = Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,comm="])
            .output()
        else {
            return data;
        };
        if !out.status.success() {
            return data;
        }
        let mut pids = Vec::new();
        for row in String::from_utf8_lossy(&out.stdout).lines() {
            let mut fields = row.split_whitespace();
            let (Some(pid), Some(parent), Some(program)) = (
                fields.next().and_then(|v| v.parse::<u32>().ok()),
                fields.next().and_then(|v| v.parse::<u32>().ok()),
                fields.last(),
            ) else {
                continue;
            };
            let name = program.rsplit('/').next().unwrap_or_default();
            if name == "aidememo" {
                data.children.entry(parent).or_default().push(pid);
                pids.push(pid);
            } else if matches!(name, "codex" | "claude") {
                data.programs.insert(pid, name.to_string());
            }
        }
        data.installed = std::env::current_exe().ok().and_then(|p| identity(&p));
        data.mapped = images(&pids);
        data
    }

    fn classify(&self, agent: &Agent) -> Image {
        if self.programs.get(&agent.pid) != Some(&agent.agent) || self.installed.is_none() {
            return Image::Unknown;
        }
        let Some(children) = self.children.get(&agent.pid) else {
            return Image::Unobserved;
        };
        if children.iter().any(|p| !self.mapped.contains_key(p)) {
            return Image::Unknown;
        }
        if children
            .iter()
            .all(|p| self.mapped.get(p) == self.installed.as_ref())
        {
            Image::Current
        } else {
            Image::Different
        }
    }
}

pub(super) fn report(store: &Path, alerts: Option<String>) -> Result<Value> {
    let snapshot = watcher::request(store, &json!({"op":"connections"}), Duration::from_secs(2))?;
    ensure!(
        snapshot["connected"] == true,
        "observer unavailable or out of date, restart the Rex memory observer"
    );
    let agents: Vec<Agent> = serde_json::from_value(snapshot["agents"].clone())?;
    let mute = watcher::socket(store)?.with_extension("muted");
    if let Some(choice) = alerts {
        match choice.as_str() {
            "off" => {
                fs::File::options()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .open(&mute)?;
            }
            "on" => {
                if mute.try_exists()? {
                    fs::remove_file(&mute)?;
                }
            }
            _ => anyhow::bail!("expected --alerts on or off"),
        }
    }
    let inventory = Inventory::read();
    let mut rows = Vec::new();
    for agent in agents {
        let image = inventory.classify(&agent);
        let mut row = serde_json::to_value(&agent)?;
        row["image"] = json!(image);
        row["ready"] = json!(agent.turn == Turn::Idle && image.needs_review());
        rows.push(row);
    }
    Ok(
        json!({"agents":rows,"alerts":!mute.try_exists()?,"desktop_supported":cfg!(target_os="macos")}),
    )
}

#[derive(Default)]
pub(super) struct Tracker {
    entries: BTreeMap<String, Entry>,
    pending: Option<oneshot::Receiver<(Instant, Inventory)>>,
}

struct Entry {
    agent: Agent,
    idle_since: Option<Instant>,
    notified: Option<Image>,
    working_since: Option<u64>,
}

impl Entry {
    fn update(&mut self, agent: Agent, now: Instant) {
        let same = self.agent.pid == agent.pid
            && self.agent.agent == agent.agent
            && self.agent.session_id == agent.session_id
            && self.agent.block_id == agent.block_id
            && self.agent.source == agent.source;
        if agent.turn == Turn::Working
            && (!same || self.agent.turn != Turn::Working || self.working_since.is_none())
        {
            self.working_since = Some(aidememo_core::time::current_epoch_ms());
        } else if !same || agent.turn == Turn::Unknown {
            self.working_since = None;
        }
        if !same {
            self.notified = None;
        }
        self.idle_since = match (same, self.agent.turn, agent.turn) {
            (true, Turn::Working, Turn::Idle) => Some(now),
            (true, Turn::Idle, Turn::Idle) => self.idle_since,
            _ => None,
        };
        self.agent = agent;
    }

    fn due(&self, at: Instant) -> bool {
        self.idle_since
            .is_some_and(|since| at.duration_since(since) >= Duration::from_secs(2))
    }

    fn completed(&mut self, at: Instant, image: Image, enabled: bool) -> bool {
        if !self.due(at) {
            return false;
        }
        self.idle_since = None;
        if image == Image::Current {
            self.notified = None;
        }
        if !enabled || !image.needs_review() || self.notified == Some(image) {
            return false;
        }
        self.notified = Some(image);
        true
    }
}

impl Tracker {
    pub(super) fn agents(&self) -> Vec<&Agent> {
        self.entries.values().map(|e| &e.agent).collect()
    }

    pub(super) fn scan(&mut self, store: &Path, agents: Vec<Agent>) {
        let now = Instant::now();
        let mut next = BTreeMap::new();
        for agent in agents {
            let key = agent.block_id.clone();
            let mut entry = self.entries.remove(&key).unwrap_or_else(|| Entry {
                agent: agent.clone(),
                idle_since: None,
                notified: None,
                working_since: None,
            });
            entry.update(agent, now);
            next.insert(key, entry);
        }
        self.entries = next;
        if let Some(mut rx) = self.pending.take() {
            match rx.try_recv() {
                Ok((at, inventory)) => {
                    let enabled = watcher::socket(store)
                        .is_ok_and(|p| p.with_extension("muted").try_exists().is_ok_and(|v| !v));
                    for entry in self.entries.values_mut() {
                        let image = inventory.classify(&entry.agent);
                        if !entry.due(at) {
                            continue;
                        }
                        let count = entry.working_since.take().map_or(0, |since| {
                            inventory.review.count(
                                &entry.agent.block_id,
                                &entry.agent.source,
                                since,
                            )
                        });
                        let refresh = entry.completed(at, image, enabled);
                        if enabled
                            && (refresh || count > 0)
                            && inventory.programs.get(&entry.agent.pid) == Some(&entry.agent.agent)
                        {
                            notify(&entry.agent, refresh.then_some(image), count);
                        }
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => self.pending = Some(rx),
                Err(oneshot::error::TryRecvError::Closed) => {}
            }
        }
        if cfg!(target_os = "macos")
            && self.pending.is_none()
            && self.entries.values().any(|e| e.due(now))
        {
            let (tx, rx) = oneshot::channel();
            self.pending = Some(rx);
            let store = store.to_owned();
            tokio::task::spawn_blocking(move || {
                let at = Instant::now();
                let mut inventory = Inventory::read();
                inventory.review = super::review::Pending::read(&store).unwrap_or_default();
                let _ = tx.send((at, inventory));
            });
        }
    }
}

fn notify(agent: &Agent, image: Option<Image>, count: usize) {
    #[cfg(target_os = "macos")]
    {
        let app = if agent.agent == "codex" {
            "Codex"
        } else {
            "Claude"
        };
        let suffix = agent
            .block_id
            .chars()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>();
        if !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let mut message = format!("{app} · {suffix}");
        if count > 0 {
            message.push_str(&format!(" · 기억 후보 {count}건 → AideMemo: Review Memory"));
        }
        if let Some(issue) = image {
            let reason = if issue == Image::Different {
                "MCP 실행 파일 변경"
            } else {
                "MCP 직접 연결 미확인"
            };
            message.push_str(&format!(" · {reason} → AideMemo: Check Agent MCP"));
        }
        tokio::spawn(async move {
            let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
            cmd.args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 1 of argv) with title \"AideMemo · 턴 완료\"",
                "-e",
                "end run",
                "--",
                &message,
            ])
            .kill_on_drop(true);
            let _ = tokio::time::timeout(Duration::from_secs(4), cmd.output()).await;
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (agent, image, count);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(turn: Turn) -> Agent {
        Agent {
            agent: "codex".into(),
            pid: 7,
            session_id: "s".into(),
            source: "work".into(),
            block_id: "b".into(),
            turn,
        }
    }

    #[test]
    fn distinguish_missing_and_unverifiable_children() {
        let a = agent(Turn::Idle);
        let mut inv = Inventory {
            installed: Some((16, 42)),
            ..Default::default()
        };
        assert_eq!(inv.classify(&a), Image::Unknown);
        inv.programs.insert(7, "codex".into());
        assert_eq!(inv.classify(&a), Image::Unobserved);
        inv.children.insert(7, vec![12]);
        inv.mapped = mapped_files("p12\nftxt\nD0x10\ni42\nn/bin/other\nftxt\nn/aidememo\n");
        assert_eq!(inv.classify(&a), Image::Unknown);
        inv.mapped = mapped_files(
            "p12\nftxt\nD0x10\ni42\nn/bin/aidememo\np13\nftxt\nD16\ni41\nn/bin/aidememo\n",
        );
        assert_eq!(inv.classify(&a), Image::Current);
        inv.children.insert(7, vec![12, 13]);
        assert_eq!(inv.classify(&a), Image::Different);
    }

    #[test]
    fn only_report_once_after_a_confirmed_idle_transition() {
        let now = Instant::now();
        let later = now + Duration::from_secs(3);
        let mut e = Entry {
            agent: agent(Turn::Idle),
            idle_since: None,
            notified: None,
            working_since: None,
        };
        e.update(agent(Turn::Idle), now);
        assert!(!e.completed(later, Image::Different, true));
        for (image, enabled, expected) in [
            (Image::Unknown, true, false),
            (Image::Different, false, false),
            (Image::Different, true, true),
            (Image::Different, true, false),
            (Image::Current, true, false),
            (Image::Different, true, true),
            (Image::Unobserved, true, true),
        ] {
            e.update(agent(Turn::Working), now);
            e.update(agent(Turn::Idle), now);
            assert!(!e.completed(now, image, enabled));
            e.update(agent(Turn::Idle), later);
            assert_eq!(e.completed(later, image, enabled), expected);
            assert!(!e.completed(later, image, enabled));
        }
    }

    #[test]
    fn changing_turn_or_owner_cancels_inflight_results() {
        let now = Instant::now();
        let later = now + Duration::from_secs(3);
        for next in [
            agent(Turn::Working),
            agent(Turn::Unknown),
            Agent {
                pid: 11,
                ..agent(Turn::Idle)
            },
            Agent {
                agent: "claude".into(),
                ..agent(Turn::Idle)
            },
            Agent {
                session_id: "new".into(),
                ..agent(Turn::Idle)
            },
        ] {
            let mut e = Entry {
                agent: agent(Turn::Working),
                idle_since: None,
                notified: None,
                working_since: None,
            };
            e.update(agent(Turn::Idle), now);
            e.update(next, later);
            assert!(!e.completed(later, Image::Different, true));
        }
    }
}
