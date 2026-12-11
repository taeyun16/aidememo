//! Exhaustive explicit-state model checking & concrete CLI conformance tests
//! for AideMemo's Rex integration, handoff lease fencing, and daemon registry.
//!
//! Exhaustive finite-state model checking: every state model runs BFS over all
//! reachable interleavings, verifies safety invariants (`AG P`) and liveness
//! reachability (`AG(when -> EF goal)`), and runs mutation selftests to prove
//! every invariant catches its injected protocol bug.

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::Hash;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

type Inv<S> = (&'static str, fn(&S) -> bool);

// ---------------------------------------------------------------------------
// Generic Explicit-State BFS Model Checker (Safety AG P + Reachability AG EF Q)
// ---------------------------------------------------------------------------

trait Machine {
    type State: Clone + Eq + Hash + std::fmt::Debug;
    type Act: Copy + Eq + std::fmt::Debug;

    fn acts(&self) -> &[Self::Act];
    fn init(&self) -> Self::State;
    fn step(&self, state: &Self::State, act: Self::Act) -> Option<Self::State>;
}

struct Graph<S, A> {
    states: Vec<S>,
    parents: Vec<Option<(usize, A)>>,
    edges: Vec<Vec<(A, usize)>>,
}

impl<S: std::fmt::Debug, A: Copy + std::fmt::Debug> Graph<S, A> {
    fn trace(&self, mut idx: usize) -> String {
        let mut steps = Vec::new();
        while let Some((prev, act)) = self.parents[idx] {
            steps.push(format!("{act:?} -> {:?}", self.states[idx]));
            idx = prev;
        }
        steps.reverse();
        format!("init {:?}\n  {}", self.states[0], steps.join("\n  "))
    }

    fn first_violation(&self, inv: impl Fn(&S) -> bool) -> Option<usize> {
        self.states.iter().position(|s| !inv(s))
    }

    fn first_dead_end(
        &self,
        when: impl Fn(&S) -> bool,
        goal: impl Fn(&S) -> bool,
    ) -> Option<usize> {
        let mut rev = vec![Vec::new(); self.states.len()];
        for (u, out) in self.edges.iter().enumerate() {
            for &(_, v) in out {
                rev[v].push(u);
            }
        }
        let mut can: Vec<bool> = self.states.iter().map(goal).collect();
        let mut q: VecDeque<usize> = (0..self.states.len()).filter(|&i| can[i]).collect();
        while let Some(v) = q.pop_front() {
            for &u in &rev[v] {
                if !can[u] {
                    can[u] = true;
                    q.push_back(u);
                }
            }
        }
        (0..self.states.len()).find(|&i| when(&self.states[i]) && !can[i])
    }

    fn transitions(&self) -> usize {
        self.edges.iter().map(Vec::len).sum()
    }
}

fn explore<M: Machine>(machine: &M, limit: usize) -> Graph<M::State, M::Act> {
    let start = machine.init();
    let mut index = HashMap::from([(start.clone(), 0usize)]);
    let mut graph = Graph {
        states: vec![start],
        parents: vec![None],
        edges: vec![Vec::new()],
    };
    let mut queue = VecDeque::from([0usize]);
    while let Some(u) = queue.pop_front() {
        let mut out = Vec::new();
        for &act in machine.acts() {
            let Some(next) = machine.step(&graph.states[u], act) else {
                continue;
            };
            let v = if let Some(&idx) = index.get(&next) {
                idx
            } else {
                let idx = graph.states.len();
                assert!(idx < limit, "state bound {limit} exceeded");
                index.insert(next.clone(), idx);
                graph.states.push(next);
                graph.parents.push(Some((u, act)));
                graph.edges.push(Vec::new());
                queue.push_back(idx);
                idx
            };
            out.push((act, v));
        }
        graph.edges[u] = out;
    }
    graph
}

// ---------------------------------------------------------------------------
// Model 1: Handoff Lease, Claim Fencing & OSC 7501 Lifecycle
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
    Pending,
    Accepted,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Outcome {
    None,
    Failed,
    Succeeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Osc {
    Idle,
    Working,
    Done,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum HandoffMutation {
    None,
    StaleClaimHeartbeat,
    StaleClaimReturn,
    HeartbeatAfterFailed,
    MissingFailureOscError,
    CompleteWithoutFact,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct HandoffState {
    phase: Phase,
    active_claim: Option<u8>,
    worker_local: [Option<u8>; 2],
    stale_worker: [Option<u8>; 2],
    outcome: Outcome,
    has_fact: bool,
    osc: [Osc; 2],
    store_write_failed: bool,
    stale_mutated: bool,
    heartbeat_after_failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffAct {
    Claim(u8),
    Heartbeat(u8),
    ReturnFailed(u8),
    ReturnOk(u8),
    ProcessFailNoFact(u8),
}

struct HandoffModel(HandoffMutation);

impl HandoffModel {
    fn worker_token(s: &HandoffState, w: u8) -> Option<u8> {
        s.worker_local[w as usize].or(s.stale_worker[w as usize])
    }

    fn fresh_claim(s: &HandoffState, w: u8) -> Option<u8> {
        let other = (1 - w) as usize;
        (1..=3u8).find(|&cid| {
            Some(cid) != s.active_claim
                && s.worker_local[other] != Some(cid)
                && s.stale_worker[other] != Some(cid)
        })
    }
}

impl Machine for HandoffModel {
    type State = HandoffState;
    type Act = HandoffAct;

    fn acts(&self) -> &[Self::Act] {
        use HandoffAct::*;
        &[
            Claim(0),
            Claim(1),
            Heartbeat(0),
            Heartbeat(1),
            ReturnFailed(0),
            ReturnFailed(1),
            ReturnOk(0),
            ReturnOk(1),
            ProcessFailNoFact(0),
            ProcessFailNoFact(1),
        ]
    }

    fn init(&self) -> Self::State {
        HandoffState {
            phase: Phase::Pending,
            active_claim: None,
            worker_local: [None, None],
            stale_worker: [None, None],
            outcome: Outcome::None,
            has_fact: false,
            osc: [Osc::Idle, Osc::Idle],
            store_write_failed: false,
            stale_mutated: false,
            heartbeat_after_failed: false,
        }
    }

    fn step(&self, s: &Self::State, act: Self::Act) -> Option<Self::State> {
        let mut n = s.clone();
        match act {
            HandoffAct::Claim(w) => {
                let can_claim = !s.store_write_failed
                    && (s.phase == Phase::Pending
                        || (s.phase == Phase::Accepted && s.outcome == Outcome::Failed));
                if !can_claim || s.worker_local[w as usize].is_some() {
                    return None;
                }
                let next_cid = Self::fresh_claim(s, w)?;
                n.phase = Phase::Accepted;
                n.active_claim = Some(next_cid);
                n.worker_local[w as usize] = Some(next_cid);
                n.stale_worker[w as usize] = None;
                n.outcome = Outcome::None;
                n.has_fact = false;
                n.osc[w as usize] = Osc::Working;
                Some(n)
            }
            HandoffAct::Heartbeat(w) => {
                let local = Self::worker_token(s, w)?;
                if s.phase != Phase::Accepted {
                    return None;
                }
                if Some(local) != s.active_claim {
                    if self.0 == HandoffMutation::StaleClaimHeartbeat {
                        n.stale_mutated = true;
                        return Some(n);
                    }
                    return None;
                }
                if s.outcome != Outcome::None {
                    if self.0 == HandoffMutation::HeartbeatAfterFailed {
                        n.heartbeat_after_failed = true;
                        return Some(n);
                    }
                    return None;
                }
                Some(n)
            }
            HandoffAct::ReturnFailed(w) => {
                let local = Self::worker_token(s, w)?;
                if s.phase != Phase::Accepted {
                    return None;
                }
                if Some(local) != s.active_claim {
                    if self.0 == HandoffMutation::StaleClaimReturn {
                        n.stale_mutated = true;
                        return Some(n);
                    }
                    return None;
                }
                s.worker_local[w as usize]?;
                n.outcome = Outcome::Failed;
                n.has_fact = true;
                n.worker_local[w as usize] = None;
                n.stale_worker[w as usize] = Some(local);
                n.osc[w as usize] = if self.0 == HandoffMutation::MissingFailureOscError {
                    Osc::Working
                } else {
                    Osc::Error
                };
                Some(n)
            }
            HandoffAct::ReturnOk(w) => {
                let local = Self::worker_token(s, w)?;
                if s.phase != Phase::Accepted {
                    return None;
                }
                if Some(local) != s.active_claim {
                    if self.0 == HandoffMutation::StaleClaimReturn {
                        n.stale_mutated = true;
                        return Some(n);
                    }
                    return None;
                }
                s.worker_local[w as usize]?;
                n.phase = Phase::Completed;
                n.outcome = Outcome::Succeeded;
                n.has_fact = self.0 != HandoffMutation::CompleteWithoutFact;
                n.worker_local[w as usize] = None;
                n.stale_worker[w as usize] = None;
                n.osc[w as usize] = Osc::Done;
                Some(n)
            }
            HandoffAct::ProcessFailNoFact(w) => {
                s.worker_local[w as usize]?;
                n.store_write_failed = true;
                n.worker_local[w as usize] = None;
                n.osc[w as usize] = if self.0 == HandoffMutation::MissingFailureOscError {
                    Osc::Working
                } else {
                    Osc::Error
                };
                Some(n)
            }
        }
    }
}

fn check_handoff_invariants(g: &Graph<HandoffState, HandoffAct>) -> Option<(&'static str, usize)> {
    let invs: [Inv<HandoffState>; 4] = [
        ("NoStaleClaimMutation", |s| !s.stale_mutated),
        ("NoHeartbeatAfterFailed", |s| !s.heartbeat_after_failed),
        ("CompletedHasFact", |s| {
            s.phase != Phase::Completed || s.has_fact
        }),
        ("OscNotWorkingAfterWorkerExit", |s| {
            (0..2).all(|w| s.worker_local[w].is_some() || s.osc[w] != Osc::Working)
        }),
    ];
    for (name, inv) in invs {
        if let Some(bad) = g.first_violation(inv) {
            return Some((name, bad));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Model 2: Rex Session Binding, Block Cache Coherency & Bounded Eviction
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RexMutation {
    None,
    StaleBlockCacheWinsOnBind,
    AllowCrossStoreFallback,
    DanglingBlockAfterEviction,
    UnboundedSessions,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RexState {
    // 2 blocks (b0, b1), 3 sessions max among ids 0..4, 2 stores (0, 1)
    block_cache: [Option<u8>; 2],
    sessions: [Option<(u8, u8)>; 4], // (store_id, canonical LRU rank 0..4)
    next_rex_id: u8,
    wrong_store_hit: bool,
    stale_bind_kept: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RexAct {
    BindWithLiveWhoami(u8, u8),   // (block, store)
    RexRestartReuseBlock(u8, u8), // (block, store) after restart issues new rex session id
    FallbackRead(u8, u8),         // (block, expected_store)
    UnbindAll,
}

struct RexModel(RexMutation);

impl RexModel {
    const CAP: usize = 3;

    fn touch(sessions: &mut [Option<(u8, u8)>; 4], rsid: u8, store: u8) {
        sessions[rsid as usize] = Some((store, 4));
        let mut active: Vec<(usize, u8)> = sessions
            .iter()
            .enumerate()
            .filter_map(|(i, x)| x.map(|(_, rank)| (i, rank)))
            .collect();
        active.sort_by_key(|&(_, rank)| rank);
        for (new_rank, (idx, _)) in active.into_iter().enumerate() {
            if let Some((st, _)) = sessions[idx] {
                sessions[idx] = Some((st, new_rank as u8));
            }
        }
    }
}

impl Machine for RexModel {
    type State = RexState;
    type Act = RexAct;

    fn acts(&self) -> &[Self::Act] {
        use RexAct::*;
        &[
            BindWithLiveWhoami(0, 0),
            BindWithLiveWhoami(0, 1),
            BindWithLiveWhoami(1, 0),
            RexRestartReuseBlock(0, 0),
            RexRestartReuseBlock(1, 1),
            FallbackRead(0, 0),
            FallbackRead(0, 1),
            UnbindAll,
        ]
    }

    fn init(&self) -> Self::State {
        RexState {
            block_cache: [None, None],
            sessions: [None; 4],
            next_rex_id: 0,
            wrong_store_hit: false,
            stale_bind_kept: false,
        }
    }

    fn step(&self, s: &Self::State, act: Self::Act) -> Option<Self::State> {
        let mut n = s.clone();
        match act {
            RexAct::BindWithLiveWhoami(blk, store) => {
                let live_rsid = blk;
                let used = if self.0 == RexMutation::StaleBlockCacheWinsOnBind {
                    if let Some(cached) = s.block_cache[blk as usize]
                        && cached != live_rsid
                    {
                        n.stale_bind_kept = true;
                    }
                    s.block_cache[blk as usize].unwrap_or(live_rsid)
                } else {
                    live_rsid
                };
                n.block_cache[blk as usize] = Some(used);
                Self::touch(&mut n.sessions, used, store);
                Self::evict_if_needed(&mut n, self.0);
                Some(n)
            }
            RexAct::RexRestartReuseBlock(blk, store) => {
                let new_id = (s.next_rex_id + 1).min(3);
                if new_id == s.next_rex_id && s.sessions[new_id as usize].is_some() {
                    return None;
                }
                n.next_rex_id = new_id;
                let rsid = if self.0 == RexMutation::StaleBlockCacheWinsOnBind {
                    if let Some(old) = s.block_cache[blk as usize]
                        && old != new_id
                    {
                        n.stale_bind_kept = true;
                    }
                    s.block_cache[blk as usize].unwrap_or(new_id)
                } else {
                    new_id
                };
                n.block_cache[blk as usize] = Some(rsid);
                Self::touch(&mut n.sessions, rsid, store);
                Self::evict_if_needed(&mut n, self.0);
                Some(n)
            }
            RexAct::FallbackRead(blk, expected_store) => {
                let rsid = s.block_cache[blk as usize]?;
                if let Some((bound_store, _)) = s.sessions[rsid as usize] {
                    if bound_store != expected_store
                        && self.0 == RexMutation::AllowCrossStoreFallback
                    {
                        n.wrong_store_hit = true;
                        return Some(n);
                    }
                    None
                } else {
                    None
                }
            }
            RexAct::UnbindAll => {
                if s.sessions.iter().all(Option::is_none)
                    && s.block_cache.iter().all(Option::is_none)
                {
                    return None;
                }
                n.block_cache = [None, None];
                n.sessions = [None; 4];
                n.next_rex_id = 0;
                Some(n)
            }
        }
    }
}

impl RexModel {
    fn evict_if_needed(n: &mut RexState, m: RexMutation) {
        if m == RexMutation::UnboundedSessions {
            return;
        }
        while n.sessions.iter().filter(|x| x.is_some()).count() > Self::CAP {
            if let Some((idx, _)) = n
                .sessions
                .iter()
                .enumerate()
                .filter_map(|(i, x)| x.map(|(_, ts)| (i, ts)))
                .min_by_key(|&(_, ts)| ts)
            {
                n.sessions[idx] = None;
            }
        }
        if m != RexMutation::DanglingBlockAfterEviction {
            for slot in &mut n.block_cache {
                if let Some(rsid) = *slot
                    && n.sessions[rsid as usize].is_none()
                {
                    *slot = None;
                }
            }
        }
    }
}

fn check_rex_invariants(g: &Graph<RexState, RexAct>) -> Option<(&'static str, usize)> {
    let invs: [Inv<RexState>; 4] = [
        ("CrossStoreIsolation", |s| !s.wrong_store_hit),
        ("LiveWhoamiOverridesStaleCache", |s| !s.stale_bind_kept),
        ("NoDanglingBlockRef", |s| {
            s.block_cache
                .iter()
                .flatten()
                .all(|&r| s.sessions[r as usize].is_some())
        }),
        ("BoundedSessions", |s| {
            s.sessions.iter().filter(|x| x.is_some()).count() <= RexModel::CAP
        }),
    ];
    for (name, inv) in invs {
        if let Some(bad) = g.first_violation(inv) {
            return Some((name, bad));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Model 3: Multi-Store Daemon Registry & Orphan-Free Startup
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DaemonMutation {
    None,
    LeaveOrphanOnTimeout,
    ThirdStoreReadsLegacyStale,
    SkipPerStoreIsolation,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DaemonState {
    // 2 tracked stores (A=0, B=1); store C=2 is never registered
    per_store_pid: [Option<u8>; 2],
    alive: [bool; 2],
    legacy_target: Option<u8>,
    orphan_pids: u8,
    false_stale_c: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DaemonAct {
    StartOk(u8),
    StartTimeout(u8),
    Crash(u8),
    Stop(u8),
    QueryThirdStore,
}

struct DaemonModel(DaemonMutation);

impl Machine for DaemonModel {
    type State = DaemonState;
    type Act = DaemonAct;

    fn acts(&self) -> &[Self::Act] {
        use DaemonAct::*;
        &[
            StartOk(0),
            StartOk(1),
            StartTimeout(0),
            Crash(0),
            Crash(1),
            Stop(0),
            Stop(1),
            QueryThirdStore,
        ]
    }

    fn init(&self) -> Self::State {
        DaemonState {
            per_store_pid: [None, None],
            alive: [false, false],
            legacy_target: None,
            orphan_pids: 0,
            false_stale_c: false,
        }
    }

    fn step(&self, s: &Self::State, act: Self::Act) -> Option<Self::State> {
        let mut n = s.clone();
        match act {
            DaemonAct::StartOk(i) => {
                if s.per_store_pid[i as usize].is_some() && s.alive[i as usize] {
                    return None;
                }
                n.alive[i as usize] = true;
                n.per_store_pid[i as usize] = Some(i + 1);
                n.legacy_target = Some(i);
                if self.0 == DaemonMutation::SkipPerStoreIsolation {
                    n.per_store_pid[(1 - i) as usize] = None;
                }
                Some(n)
            }
            DaemonAct::StartTimeout(_) => {
                if self.0 == DaemonMutation::LeaveOrphanOnTimeout && s.orphan_pids < 2 {
                    n.orphan_pids += 1;
                    return Some(n);
                }
                None
            }
            DaemonAct::Crash(i) => {
                if !s.alive[i as usize] {
                    return None;
                }
                n.alive[i as usize] = false;
                Some(n)
            }
            DaemonAct::Stop(i) => {
                let had_reg = s.per_store_pid[i as usize].is_some();
                if !had_reg {
                    return None;
                }
                n.alive[i as usize] = false;
                n.per_store_pid[i as usize] = None;
                if n.legacy_target == Some(i) {
                    n.legacy_target = None;
                }
                Some(n)
            }
            DaemonAct::QueryThirdStore => {
                if s.legacy_target.is_some() && self.0 == DaemonMutation::ThirdStoreReadsLegacyStale
                {
                    n.false_stale_c = true;
                    return Some(n);
                }
                None
            }
        }
    }
}

fn check_daemon_invariants(g: &Graph<DaemonState, DaemonAct>) -> Option<(&'static str, usize)> {
    let invs: [Inv<DaemonState>; 3] = [
        ("NoOrphanPidOnStartTimeout", |s| s.orphan_pids == 0),
        ("ThirdStoreNeverFalseStale", |s| !s.false_stale_c),
        ("StoppingADoesNotDropAliveB", |s| {
            !(s.alive[1] && s.per_store_pid[1].is_none())
        }),
    ];
    for (name, inv) in invs {
        if let Some(bad) = g.first_violation(inv) {
            return Some((name, bad));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Exhaustive Verification Tests + Mutation Selftests + Concrete CLI Replay
// ---------------------------------------------------------------------------

#[test]
fn formal_model_1_handoff_lease_fencing_and_mutations() {
    let g = explore(&HandoffModel(HandoffMutation::None), 4_096);
    println!(
        "Model 1 (Handoff): {} reachable states, {} transitions",
        g.states.len(),
        g.transitions()
    );
    if let Some((inv, idx)) = check_handoff_invariants(&g) {
        panic!("invariant {inv} broken:\n{}", g.trace(idx));
    }
    assert!(
        g.first_dead_end(
            |s| s.phase != Phase::Completed && !s.store_write_failed,
            |s| s.phase == Phase::Completed
        )
        .is_none(),
        "handoff state can get stuck before reaching Completed"
    );

    for m in [
        HandoffMutation::StaleClaimHeartbeat,
        HandoffMutation::StaleClaimReturn,
        HandoffMutation::HeartbeatAfterFailed,
        HandoffMutation::MissingFailureOscError,
        HandoffMutation::CompleteWithoutFact,
    ] {
        let mg = explore(&HandoffModel(m), 4_096);
        assert!(
            check_handoff_invariants(&mg).is_some(),
            "mutation {m:?} escaped invariant checks"
        );
    }
}

#[test]
fn formal_model_2_rex_binding_coherency_and_mutations() {
    let g = explore(&RexModel(RexMutation::None), 4_096);
    println!(
        "Model 2 (RexBindings): {} reachable states, {} transitions",
        g.states.len(),
        g.transitions()
    );
    if let Some((inv, idx)) = check_rex_invariants(&g) {
        panic!("invariant {inv} broken:\n{}", g.trace(idx));
    }
    assert!(
        g.first_dead_end(
            |s| s.sessions.iter().any(Option::is_some),
            |s| s.sessions.iter().all(Option::is_none) && s.block_cache.iter().all(Option::is_none)
        )
        .is_none(),
        "Rex registry could not always return to clean unbound state"
    );

    for m in [
        RexMutation::StaleBlockCacheWinsOnBind,
        RexMutation::AllowCrossStoreFallback,
        RexMutation::DanglingBlockAfterEviction,
        RexMutation::UnboundedSessions,
    ] {
        let mg = explore(&RexModel(m), 4_096);
        assert!(
            check_rex_invariants(&mg).is_some(),
            "mutation {m:?} escaped invariant checks"
        );
    }
}

#[test]
fn formal_model_3_daemon_registry_isolation_and_mutations() {
    let g = explore(&DaemonModel(DaemonMutation::None), 4_096);
    println!(
        "Model 3 (DaemonRegistry): {} reachable states, {} transitions",
        g.states.len(),
        g.transitions()
    );
    if let Some((inv, idx)) = check_daemon_invariants(&g) {
        panic!("invariant {inv} broken:\n{}", g.trace(idx));
    }

    for m in [
        DaemonMutation::LeaveOrphanOnTimeout,
        DaemonMutation::ThirdStoreReadsLegacyStale,
        DaemonMutation::SkipPerStoreIsolation,
    ] {
        let mg = explore(&DaemonModel(m), 4_096);
        assert!(
            check_daemon_invariants(&mg).is_some(),
            "mutation {m:?} escaped invariant checks"
        );
    }
}

// ---------------------------------------------------------------------------
// Model 4: Rex Tab Isolation, Symmetric Cross-Tab Linking & Primary/Client Sync
// ---------------------------------------------------------------------------

const FACT_W0: u8 = 0b0001;
const FACT_W1: u8 = 0b0010;
const FACT_W2: u8 = 0b0100;
const FACT_W0_CLIENT: u8 = 0b1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ClusterMutation {
    None,
    UnlinkedCrossTabLeak,
    AsymmetricLink,
    LinkLeaksThirdTab,
    UnlinkKeepsStaleLink,
    OnlineClientWritesLocalOnly,
    SyncPullOnlyDropsOffline,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ClusterState {
    primary_facts: u8,
    client_facts: u8,
    linked_0_1: bool,
    online: bool,
    just_unlinked: bool,
    synced: bool,
    online_write_missed_primary: bool,
    vis: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClusterAct {
    WriteTab(u8),
    Link01,
    Unlink01,
    GoOffline,
    GoOnline,
    ClientWriteW0,
    RexSync,
}

struct RexTabAndClusterModel(ClusterMutation);

impl RexTabAndClusterModel {
    fn compute_vis(&self, facts: u8, linked_0_1: bool) -> [u8; 3] {
        let w0_own = facts & (FACT_W0 | FACT_W0_CLIENT);
        let w1_own = facts & FACT_W1;
        let w2_own = facts & FACT_W2;
        let mut v0 = w0_own;
        let mut v1 = w1_own;
        let mut v2 = w2_own;
        if linked_0_1 {
            v0 |= w1_own;
            if self.0 != ClusterMutation::AsymmetricLink {
                v1 |= w0_own;
            }
            if self.0 == ClusterMutation::LinkLeaksThirdTab {
                v2 |= w0_own | w1_own;
            }
        } else if self.0 == ClusterMutation::UnlinkedCrossTabLeak {
            v0 |= w1_own;
        }
        [v0, v1, v2]
    }
}

impl Machine for RexTabAndClusterModel {
    type State = ClusterState;
    type Act = ClusterAct;

    fn acts(&self) -> &[Self::Act] {
        use ClusterAct::*;
        &[
            WriteTab(0),
            WriteTab(1),
            WriteTab(2),
            Link01,
            Unlink01,
            GoOffline,
            GoOnline,
            ClientWriteW0,
            RexSync,
        ]
    }

    fn init(&self) -> Self::State {
        ClusterState {
            primary_facts: 0,
            client_facts: 0,
            linked_0_1: false,
            online: true,
            just_unlinked: false,
            synced: true,
            online_write_missed_primary: false,
            vis: [0, 0, 0],
        }
    }

    fn step(&self, s: &Self::State, act: Self::Act) -> Option<Self::State> {
        let mut n = s.clone();
        n.just_unlinked = false;
        match act {
            ClusterAct::WriteTab(tab) => {
                let bit = match tab {
                    0 => FACT_W0,
                    1 => FACT_W1,
                    2 => FACT_W2,
                    _ => return None,
                };
                if (s.primary_facts & bit) != 0 {
                    return None;
                }
                n.primary_facts |= bit;
                n.synced = n.primary_facts == n.client_facts;
            }
            ClusterAct::Link01 => {
                if s.linked_0_1 {
                    return None;
                }
                n.linked_0_1 = true;
            }
            ClusterAct::Unlink01 => {
                if !s.linked_0_1 {
                    return None;
                }
                n.just_unlinked = true;
                if self.0 != ClusterMutation::UnlinkKeepsStaleLink {
                    n.linked_0_1 = false;
                }
            }
            ClusterAct::GoOffline => {
                if !s.online {
                    return None;
                }
                n.online = false;
            }
            ClusterAct::GoOnline => {
                if s.online {
                    return None;
                }
                n.online = true;
            }
            ClusterAct::ClientWriteW0 => {
                if s.online {
                    if (s.primary_facts & FACT_W0_CLIENT) != 0 {
                        return None;
                    }
                    if self.0 == ClusterMutation::OnlineClientWritesLocalOnly {
                        n.client_facts |= FACT_W0_CLIENT;
                        n.online_write_missed_primary = true;
                    } else {
                        n.primary_facts |= FACT_W0_CLIENT;
                    }
                } else {
                    if (s.client_facts & FACT_W0_CLIENT) != 0 {
                        return None;
                    }
                    n.client_facts |= FACT_W0_CLIENT;
                }
                n.synced = n.primary_facts == n.client_facts;
            }
            ClusterAct::RexSync => {
                if !s.online || s.primary_facts == s.client_facts {
                    return None;
                }
                if self.0 == ClusterMutation::SyncPullOnlyDropsOffline {
                    n.client_facts |= n.primary_facts;
                } else {
                    let merged = n.primary_facts | n.client_facts;
                    n.primary_facts = merged;
                    n.client_facts = merged;
                }
                n.synced = true;
            }
        }
        n.vis = self.compute_vis(n.primary_facts, n.linked_0_1);
        Some(n)
    }
}

fn check_cluster_invariants(g: &Graph<ClusterState, ClusterAct>) -> Option<(&'static str, usize)> {
    let invs: [Inv<ClusterState>; 6] = [
        ("NoCrossTabLeakWhenUnlinked", |s| {
            s.linked_0_1
                || ((s.vis[0] & (FACT_W1 | FACT_W2)) == 0
                    && (s.vis[1] & (FACT_W0 | FACT_W0_CLIENT | FACT_W2)) == 0)
        }),
        ("LinkedTabsMutuallyVisible", |s| {
            !s.linked_0_1
                || (s.vis[0] == (s.primary_facts & (FACT_W0 | FACT_W0_CLIENT | FACT_W1))
                    && s.vis[1] == (s.primary_facts & (FACT_W0 | FACT_W0_CLIENT | FACT_W1)))
        }),
        ("ThirdTabStillIsolated", |s| {
            s.vis[2] == (s.primary_facts & FACT_W2)
        }),
        ("UnlinkRestoresIsolation", |s| {
            !s.just_unlinked
                || (!s.linked_0_1
                    && (s.vis[0] & FACT_W1) == 0
                    && (s.vis[1] & (FACT_W0 | FACT_W0_CLIENT)) == 0)
        }),
        ("OnlineClientWritesGoToPrimary", |s| {
            !s.online_write_missed_primary
        }),
        ("OfflineClientWritesConvergeOnSync", |s| {
            !s.synced || s.primary_facts == s.client_facts
        }),
    ];
    for (name, inv) in invs {
        if let Some(bad) = g.first_violation(inv) {
            return Some((name, bad));
        }
    }
    None
}

#[test]
fn formal_model_4_rex_tab_isolation_linking_and_cluster_sync() {
    let g = explore(&RexTabAndClusterModel(ClusterMutation::None), 8_192);
    println!(
        "Model 4 (RexTabAndCluster): {} reachable states, {} transitions",
        g.states.len(),
        g.transitions()
    );
    if let Some((inv, idx)) = check_cluster_invariants(&g) {
        panic!("invariant {inv} broken:\n{}", g.trace(idx));
    }
    assert!(
        g.first_dead_end(
            |s| s.primary_facts != s.client_facts,
            |s| s.primary_facts == s.client_facts
        )
        .is_none(),
        "Primary and Client could not always converge via rex sync"
    );
    assert!(
        g.first_dead_end(|s| s.linked_0_1, |s| !s.linked_0_1)
            .is_none(),
        "Linked tabs could not always unlink back to strict isolation"
    );

    for m in [
        ClusterMutation::UnlinkedCrossTabLeak,
        ClusterMutation::AsymmetricLink,
        ClusterMutation::LinkLeaksThirdTab,
        ClusterMutation::UnlinkKeepsStaleLink,
        ClusterMutation::OnlineClientWritesLocalOnly,
        ClusterMutation::SyncPullOnlyDropsOffline,
    ] {
        let mg = explore(&RexTabAndClusterModel(m), 8_192);
        assert!(
            check_cluster_invariants(&mg).is_some(),
            "mutation {m:?} escaped invariant checks"
        );
    }
}

#[test]
fn concrete_cli_conformance_failed_worker_blocks_post_failure_heartbeat_and_reclaims() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("fv.sqlite");
    let mode_flag = tmp.path().join("fail_once");
    fs::write(&mode_flag, "1").unwrap();

    let fake_claude = bin_dir.join("claude");
    fs::write(
        &fake_claude,
        format!(
            "#!/bin/sh\nif [ -f \"{}\" ]; then\n  rm -f \"{}\"\n  echo 'transient error' >&2\n  exit 7\nfi\nprintf '{{\"summary\":\"reclaimed and passed\",\"changed_files\":[],\"validations\":[\"ok\"],\"done_when_met\":true,\"blockers\":[]}}'\n",
            mode_flag.display(),
            mode_flag.display()
        ),
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_claude).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_claude, perms).unwrap();

    let run_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_aidememo"))
            .env("HOME", tmp.path())
            .env("AIDEMEMO_CONFIG", &cfg)
            .env("AIDEMEMO_ACTOR_ID", "claude-fv")
            .arg("--store")
            .arg(&store)
            .arg("--backend")
            .arg("libsqlite")
            .args(args)
            .output()
            .expect("run aidememo")
    };

    let ws = tmp.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "agent",
            "add",
            "claude-fv",
            "--type",
            "claude",
            "--binary",
            fake_claude.to_str().unwrap(),
            "--workspace",
            ws,
            "--source-id",
            "fv-ns",
        ])
        .status
        .success()
    );
    let sess: Value = serde_json::from_slice(
        &run_cli(&["--json", "session", "new", "--source-id", "fv-ns", "FV"]).stdout,
    )
    .unwrap();
    let sent: Value = serde_json::from_slice(
        &run_cli(&[
            "--json",
            "handoff",
            "send",
            "--from",
            "coord",
            "claude-fv",
            sess["session_id"].as_str().unwrap(),
        ])
        .stdout,
    )
    .unwrap();
    let hid = sent["handoff_id"].as_str().unwrap();

    // Run 1 fails -> stays Accepted with outcome=failed, post-failure heartbeat rejected!
    let first = run_cli(&["--json", "handoff", "run", "claude-fv", hid]);
    assert!(!first.status.success());
    let first_json: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first_json["assignment_status"], "accepted");
    assert!(
        !run_cli(&["--json", "handoff", "heartbeat", hid])
            .status
            .success(),
        "post-failure heartbeat must fail until reclaimed"
    );

    // Run 2 reclaims with attempt_count=2 and completes!
    let second = run_cli(&["--json", "handoff", "run", "claude-fv", hid]);
    assert!(second.status.success());
    let shown: Value =
        serde_json::from_slice(&run_cli(&["--json", "handoff", "show", hid]).stdout).unwrap();
    assert_eq!(shown["status"], "completed");
    assert_eq!(shown["attempt_count"], 2);
}

// ---------------------------------------------------------------------------
// Model 5: 4-Tier Session-Move Lineage, Cross-Session Inbox & Spare-Host Select
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FourTierMutation {
    None,
    TabMoveResetsSourceNamespace,
    TabMoveDropsHistoryEdge,
    InboxFiltersByReceiverTab,
    AutoSelectPicksOverloadedLocal,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FourTierState {
    // Tab 0 starts in Rex session 0, can move across sessions 0..=2.
    tab_session: u8,
    tab_source_id: u8, // invariant: stays bound to immutable window identity (0)
    move_count: u8,
    edge_0_to_1: bool,
    edge_1_to_2: bool,
    // Cross-session handoff written in tab_source_id (0) to actor on tab_source 1.
    handoff_pending: bool,
    handoff_returned: bool,
    inbox_visible_on_other_tab: bool,
    // Host offload: bitmask bit 0 = local overloaded, bit 1 = peer spare & reachable.
    local_overloaded: bool,
    peer_reachable: bool,
    selected_host: u8, // 0 = local, 1 = peer
    bad_source_on_move: bool,
    dropped_lineage: bool,
    missed_cross_tab_inbox: bool,
    bad_host_offload: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FourTierAct {
    MoveTabTo(u8),
    DispatchCrossTabHandoff,
    ReceiverPollInboxAndReturn,
    ToggleLoad(bool, bool), // (local_overloaded, peer_reachable)
    SelectOffloadHost,
}

struct FourTierModel(FourTierMutation);

impl Machine for FourTierModel {
    type State = FourTierState;
    type Act = FourTierAct;

    fn acts(&self) -> &[Self::Act] {
        use FourTierAct::*;
        &[
            MoveTabTo(0),
            MoveTabTo(1),
            MoveTabTo(2),
            DispatchCrossTabHandoff,
            ReceiverPollInboxAndReturn,
            ToggleLoad(false, true),
            ToggleLoad(true, true),
            ToggleLoad(true, false),
            SelectOffloadHost,
        ]
    }

    fn init(&self) -> Self::State {
        FourTierState {
            tab_session: 0,
            tab_source_id: 0,
            move_count: 0,
            edge_0_to_1: false,
            edge_1_to_2: false,
            handoff_pending: false,
            handoff_returned: false,
            inbox_visible_on_other_tab: false,
            local_overloaded: false,
            peer_reachable: true,
            selected_host: 0,
            bad_source_on_move: false,
            dropped_lineage: false,
            missed_cross_tab_inbox: false,
            bad_host_offload: false,
        }
    }

    fn step(&self, s: &Self::State, a: Self::Act) -> Option<Self::State> {
        let mut n = s.clone();
        match a {
            FourTierAct::MoveTabTo(dest) => {
                if dest == s.tab_session {
                    return None;
                }
                let prev = s.tab_session;
                n.tab_session = dest;
                n.move_count = s.move_count.saturating_add(1).min(4);
                if self.0 == FourTierMutation::TabMoveResetsSourceNamespace {
                    n.tab_source_id = dest;
                    n.bad_source_on_move = true;
                }
                if self.0 == FourTierMutation::TabMoveDropsHistoryEdge {
                    n.dropped_lineage = true;
                } else {
                    if prev == 0 && dest == 1 {
                        n.edge_0_to_1 = true;
                    }
                    if prev == 1 && dest == 2 {
                        n.edge_1_to_2 = true;
                    }
                }
            }
            FourTierAct::DispatchCrossTabHandoff => {
                if s.handoff_pending || s.handoff_returned {
                    return None;
                }
                n.handoff_pending = true;
                if self.0 == FourTierMutation::InboxFiltersByReceiverTab {
                    n.inbox_visible_on_other_tab = false;
                    n.missed_cross_tab_inbox = true;
                } else {
                    n.inbox_visible_on_other_tab = true;
                }
            }
            FourTierAct::ReceiverPollInboxAndReturn => {
                if !s.handoff_pending {
                    return None;
                }
                if !s.inbox_visible_on_other_tab {
                    n.missed_cross_tab_inbox = true;
                    return Some(n);
                }
                n.handoff_pending = false;
                n.handoff_returned = true;
            }
            FourTierAct::ToggleLoad(over, reach) => {
                if s.local_overloaded == over && s.peer_reachable == reach {
                    return None;
                }
                n.local_overloaded = over;
                n.peer_reachable = reach;
            }
            FourTierAct::SelectOffloadHost => {
                if s.local_overloaded && s.peer_reachable {
                    if self.0 == FourTierMutation::AutoSelectPicksOverloadedLocal {
                        n.selected_host = 0;
                        n.bad_host_offload = true;
                    } else {
                        n.selected_host = 1;
                    }
                } else if !s.peer_reachable {
                    n.selected_host = 0;
                }
            }
        }
        Some(n)
    }
}

fn check_four_tier_invariants(
    g: &Graph<FourTierState, FourTierAct>,
) -> Option<(&'static str, usize)> {
    let invs: [Inv<FourTierState>; 4] = [
        ("TabSourceImmutableAcrossSessionMoves", |s| {
            !s.bad_source_on_move && s.tab_source_id == 0
        }),
        ("SessionMoveLineagePreserved", |s| !s.dropped_lineage),
        ("CrossTabAndHostInboxVisible", |s| !s.missed_cross_tab_inbox),
        ("SpareReachablePeerPickedWhenLocalOverloaded", |s| {
            !s.bad_host_offload
        }),
    ];
    for (name, inv) in invs {
        if let Some(bad) = g.first_violation(inv) {
            return Some((name, bad));
        }
    }
    None
}

#[test]
fn formal_model_5_four_tier_session_move_lineage_and_cross_host_handoff() {
    let g = explore(&FourTierModel(FourTierMutation::None), 8_192);
    println!(
        "Model 5 (FourTierTopology): {} reachable states, {} transitions",
        g.states.len(),
        g.transitions()
    );
    if let Some((inv, idx)) = check_four_tier_invariants(&g) {
        panic!("invariant {inv} broken:\n{}", g.trace(idx));
    }
    assert!(
        g.first_dead_end(|s| s.handoff_pending, |s| s.handoff_returned)
            .is_none(),
        "Cross-session/cross-tab handoff could not always complete and return"
    );

    for m in [
        FourTierMutation::TabMoveResetsSourceNamespace,
        FourTierMutation::TabMoveDropsHistoryEdge,
        FourTierMutation::InboxFiltersByReceiverTab,
        FourTierMutation::AutoSelectPicksOverloadedLocal,
    ] {
        let mg = explore(&FourTierModel(m), 8_192);
        assert!(
            check_four_tier_invariants(&mg).is_some(),
            "mutation {m:?} escaped invariant checks"
        );
    }
}
