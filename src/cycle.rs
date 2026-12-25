//! Handle-scoped reference-cycle collector (`Cycles`).
//!
//! Plain Rift data values (`Record`, `Variant`, `List`, `Map`, `Func`, `Text`, `Bytes`)
//! are immutable or copy-on-write and strictly acyclic. A reference cycle can only arise
//! through handles whose contents become populated after creation:
//!
//! - `Channel`, when a container value is sent into its queue (`Op::Send`), and
//! - `Task`, when a task finishes with a container `Outcome::Done(v)` (for example a
//!   parent task returning a child task whose `parent` points back, or two tasks holding
//!   each other).
//!
//! `Cycles` tracks weak handles to channels that have received at least one container
//! value and finished tasks whose outcome is a container value. Runs that never send
//! container values on channels or return containers from tasks pay zero collection cost.
//!
//! ## Soundness under concurrency
//!
//! Mid-run collection (`quiescent == false`) never pauses worker threads and never
//! deadlocks:
//!
//! 1. Candidate channels are acquired with `try_lock_for_cycle()`, which skips any
//!    contended channel or channel with parked waiters (any such channel is externally
//!    live). While held, no other thread can read or mutate the candidate channel's queue.
//! 2. Candidate tasks must be finished (`is_finished()`), have `live() == 0`,
//!    `is_slot_closed()`, and no external weak references (`weak_count == expected_weak`).
//!    Each candidate task is frozen with `try_lock_for_cycle()` (sets `COLLECTING` when
//!    zero `OutcomeGuard` readers are active), so no other thread can read or clone
//!    values out of `outcome` during the sweep. Contended tasks are skipped as live.
//! 3. All reachable non-handle containers (`Fields`, `Items`, `Map`, `Func`) are
//!    copy-on-write and therefore immutable while referenced by a candidate handle.
//! 4. Directed edges along which an external thread can transfer a reference token
//!    (`clone child; drop parent`) are strictly `Fields`/`List`/`Map`/`Func` -> child.
//!    Neither locked `Channel` queues nor frozen `Task` outcomes nor `Task.parent` allow
//!    external token transfer. Because those four container types are strictly acyclic,
//!    the token-transfer subgraph is always a DAG even mid-run. Reading actual reference
//!    counts with `Acquire` ordering in topological order (parents before children)
//!    synchronizes with every `Release` decrement (`Thin`, `Items`, `Arc`, JIT `stlxr`/
//!    `lock`), guaranteeing any external reference token is observed on at least one node.
//!    References that a thread borrowed (`crate::loan`) are in the count and are never
//!    internal, so a container with a loan is live until the loan is given back.
//! 5. Liveness propagates along all directed edges; only nodes with zero external
//!    references and unreachable from any live node are broken (channel queues drained
//!    under lock, dead task outcomes taken under `TaskCycleGuard` after an `Acquire`
//!    fence). All drained values and temporary strong handles are dropped after releasing
//!    every lock and guard.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{Ordering, fence};

use crate::channel::{Channel, ChannelCycleGuard, WeakChannel};
use crate::handle;
use crate::items::{self, Items};
use crate::value::{Fields, Func, Map, Outcome, Task, TaskCycleGuard, Value, WeakTask};

/// Minimum number of registered cyclic-capable handles before triggering a mid-run sweep.
const MIN_THRESHOLD: usize = 64;

/// Per-`Run` handle-scoped cycle collector.
pub struct Cycles {
    state: Mutex<CyclesState>,
}

struct CyclesState {
    channels: Vec<WeakChannel>,
    tasks: Vec<WeakTask>,
    /// Registrations since the last prune/sweep; triggers a check once it reaches
    /// `next_threshold` so acyclic loops never thrash and cyclic loops stay bounded.
    added_since_sweep: usize,
    next_threshold: usize,
    collecting: bool,
}

impl CyclesState {
    fn prune_dead_weaks(&mut self) {
        self.channels.retain(|w| w.strong_count() > 0);
        self.tasks.retain(|w| w.strong_count() > 0);
    }
}

/// Values and handles detached from dead cycles, dropped only after every lock is released.
/// Field order matters: `drained_values` and `drained_outcomes` drop first to break the
/// cycle references before `kept_channels` and `kept_tasks` drop the collector's handles.
struct CollectedWork {
    broken: usize,
    _drained_values: Vec<Value>,
    _drained_outcomes: Vec<Outcome>,
    _kept_channels: Vec<Channel>,
    _kept_tasks: Vec<Task>,
}

#[derive(Clone, Copy)]
enum NodeKind<'a> {
    Channel {
        kept_idx: usize,
    },
    Task {
        kept_idx: usize,
        expected_weak: usize,
    },
    Fields(&'a Fields),
    List(&'a Items),
    Map(&'a Map),
    Func(&'a Func),
}

struct Node<'a> {
    kind: NodeKind<'a>,
    internal_refs: usize,
    /// `(target_node_id, can_transfer_token)`.
    edges: Vec<(usize, bool)>,
}

impl Default for Cycles {
    fn default() -> Cycles {
        Cycles::new()
    }
}

impl Cycles {
    pub fn new() -> Cycles {
        Cycles {
            state: Mutex::new(CyclesState {
                channels: Vec::new(),
                tasks: Vec::new(),
                added_since_sweep: 0,
                next_threshold: MIN_THRESHOLD,
                collecting: false,
            }),
        }
    }

    /// Registers a channel after its first container `send` and runs a mid-run collection
    /// when the amortized threshold is reached.
    pub fn register_channel(&self, channel: &Channel) {
        self.register(Some(channel.downgrade()), None);
    }

    /// Registers a task that is finishing with a container `Outcome::Done` and runs a
    /// mid-run collection when the amortized threshold is reached.
    pub fn register_task(&self, task: &Task) {
        self.register(None, Some(task.downgrade()));
    }

    fn register(&self, channel: Option<WeakChannel>, task: Option<WeakTask>) {
        let work = {
            let mut s = crate::channel::lock(&self.state);
            if let Some(c) = channel {
                s.channels.push(c);
            }
            if let Some(t) = task {
                s.tasks.push(t);
            }
            s.added_since_sweep += 1;
            if s.collecting || s.added_since_sweep < s.next_threshold {
                return;
            }
            s.added_since_sweep = 0;
            s.prune_dead_weaks();
            let total = s.channels.len() + s.tasks.len();
            if total < s.next_threshold {
                // Never raise `next_threshold` without running a collection pass (which
                // would allow cyclic handles to escape collection), but do shrink it back
                // down after a burst of acyclic handles has been freed.
                s.next_threshold = s
                    .next_threshold
                    .min(total.saturating_mul(2).max(MIN_THRESHOLD));
                return;
            }
            s.collecting = true;
            collect_locked(&s, false)
        };
        struct Finish<'a>(&'a Cycles);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                let mut s = crate::channel::lock(&self.0.state);
                s.prune_dead_weaks();
                let live = s.channels.len() + s.tasks.len();
                s.next_threshold = live.saturating_mul(2).max(MIN_THRESHOLD);
                s.added_since_sweep = 0;
                s.collecting = false;
            }
        }
        let _finish = Finish(self);
        drop(work);
    }

    /// Reclaims all remaining unreachable handle cycles at run end, when no worker threads
    /// are executing. Returns the number of cyclic handles broken.
    pub fn collect_at_end(&self) -> usize {
        self.collect_with(true)
    }

    /// Runs an explicit collection pass (`quiescent = false` for concurrent mode, `true`
    /// for stop-the-world / run-end mode). Returns the number of cyclic handles broken.
    pub fn collect_now(&self, quiescent: bool) -> usize {
        self.collect_with(quiescent)
    }

    /// Number of currently tracked live channel and task handles (after pruning dead weak
    /// references). Used by tests to verify cycles are freed mid-run and at run end.
    pub fn tracked_live(&self) -> usize {
        let mut s = crate::channel::lock(&self.state);
        s.prune_dead_weaks();
        s.channels.len() + s.tasks.len()
    }

    fn collect_with(&self, quiescent: bool) -> usize {
        let work = {
            let mut s = crate::channel::lock(&self.state);
            s.prune_dead_weaks();
            if s.channels.is_empty() && s.tasks.is_empty() {
                s.next_threshold = MIN_THRESHOLD;
                return 0;
            }
            collect_locked(&s, quiescent)
        };
        let broken = work.broken;
        drop(work);
        let mut s = crate::channel::lock(&self.state);
        s.prune_dead_weaks();
        let live = s.channels.len() + s.tasks.len();
        s.next_threshold = live.saturating_mul(2).max(MIN_THRESHOLD);
        s.added_since_sweep = 0;
        broken
    }
}

/// Discovers any unregistered finished `Task`s reachable from `values` via iterative DFS,
/// pushing eligible tasks onto `found` without mutating `kept_tasks` during the borrow.
fn discover_tasks_in_values(
    roots: &[&Value],
    seen_containers: &mut HashSet<usize>,
    seen_tasks: &mut HashSet<usize>,
    found: &mut Vec<Task>,
) {
    let mut stack: Vec<&Value> = roots.to_vec();
    while let Some(v) = stack.pop() {
        match v {
            Value::Record(f) | Value::Variant(_, Some(f)) if !f.is_empty() => {
                if seen_containers.insert(f.as_ptr() as usize) {
                    stack.extend(f.iter());
                }
            }
            Value::List(l) if l.kind() == items::Kind::Values && !l.is_empty() => {
                if seen_containers.insert(l.as_ptr() as usize)
                    && let items::View::Values(vs) = l.view()
                {
                    stack.extend(vs.iter());
                }
            }
            Value::Map(m) if !m.is_empty() => {
                if seen_containers.insert(m.as_ptr() as usize) {
                    stack.extend(m.iter().map(|(_, val)| val));
                }
            }
            Value::Func(f) if !f.0.captures.is_empty() => {
                if seen_containers.insert(f.as_ptr() as usize) {
                    stack.extend(f.0.captures.iter());
                }
            }
            Value::Handle(h) => {
                if let handle::View::Task(t) = h.view() {
                    let ptr = t.as_ptr() as usize;
                    if seen_tasks.insert(ptr)
                        && t.is_finished()
                        && t.live() == 0
                        && t.is_slot_closed()
                        && t.weak_count() == 0
                    {
                        found.push((*t).clone());
                    }
                }
            }
            _ => {}
        }
    }
}

fn visit_child<'a>(
    src: usize,
    v: &'a Value,
    can_transfer: bool,
    nodes: &mut Vec<Node<'a>>,
    node_by_ptr: &mut HashMap<usize, usize>,
    expand: &mut Vec<usize>,
) {
    let dst = match v {
        Value::Record(f) | Value::Variant(_, Some(f)) if !f.is_empty() => {
            let ptr = f.as_ptr() as usize;
            Some(*node_by_ptr.entry(ptr).or_insert_with(|| {
                let id = nodes.len();
                nodes.push(Node {
                    kind: NodeKind::Fields(f),
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
                id
            }))
        }
        Value::List(l) if l.kind() == items::Kind::Values && !l.is_empty() => {
            let ptr = l.as_ptr() as usize;
            Some(*node_by_ptr.entry(ptr).or_insert_with(|| {
                let id = nodes.len();
                nodes.push(Node {
                    kind: NodeKind::List(l),
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
                id
            }))
        }
        Value::Map(m) if !m.is_empty() => {
            let ptr = m.as_ptr() as usize;
            Some(*node_by_ptr.entry(ptr).or_insert_with(|| {
                let id = nodes.len();
                nodes.push(Node {
                    kind: NodeKind::Map(m),
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
                id
            }))
        }
        Value::Func(f) if !f.0.captures.is_empty() => {
            let ptr = f.as_ptr() as usize;
            Some(*node_by_ptr.entry(ptr).or_insert_with(|| {
                let id = nodes.len();
                nodes.push(Node {
                    kind: NodeKind::Func(f),
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
                id
            }))
        }
        Value::Handle(h) => match h.view() {
            handle::View::Channel(c) => node_by_ptr.get(&(c.as_ptr() as usize)).copied(),
            handle::View::Task(t) => node_by_ptr.get(&(t.as_ptr() as usize)).copied(),
            handle::View::Socket(_) => None,
        },
        _ => None,
    };
    if let Some(dst) = dst {
        nodes[src].edges.push((dst, can_transfer));
        nodes[dst].internal_refs += 1;
    }
}

fn collect_locked(state: &CyclesState, quiescent: bool) -> CollectedWork {
    // Phase 0: upgrade weak handles (deduplicated) and try-lock candidate channels.
    let mut kept_channels: Vec<Channel> = Vec::new();
    let mut seen_channels: HashSet<usize> = HashSet::new();
    for w in &state.channels {
        if let Some(ch) = w.upgrade()
            && seen_channels.insert(ch.as_ptr() as usize)
        {
            kept_channels.push(ch);
        }
    }

    let mut guards: Vec<Option<ChannelCycleGuard<'_>>> = Vec::with_capacity(kept_channels.len());
    let mut any_candidate = false;
    for ch in &kept_channels {
        let guard = if ch.weak_count() == 1 {
            ch.try_lock_for_cycle()
        } else {
            None
        };
        if guard.is_some() {
            any_candidate = true;
        }
        guards.push(guard);
    }

    // Upgrade registered tasks and track all seen task pointers (including ineligible ones)
    // so discovery never confuses a registered task for an unregistered one.
    let mut kept_tasks: Vec<Task> = Vec::new();
    let mut expected_weaks: Vec<usize> = Vec::new();
    let mut seen_tasks: HashSet<usize> = HashSet::new();
    for w in &state.tasks {
        if let Some(t) = w.upgrade() {
            let ptr = t.as_ptr() as usize;
            if seen_tasks.insert(ptr)
                && t.is_finished()
                && t.live() == 0
                && t.is_slot_closed()
                && t.weak_count() == 1
            {
                kept_tasks.push(t);
                expected_weaks.push(1);
                any_candidate = true;
            }
        }
    }

    if !any_candidate {
        drop(guards);
        return CollectedWork {
            broken: 0,
            _drained_values: Vec::new(),
            _drained_outcomes: Vec::new(),
            _kept_channels: kept_channels,
            _kept_tasks: kept_tasks,
        };
    }

    // Pre-phase: discover any unregistered finished tasks reachable from candidate
    // channels or tasks (e.g., a child task returning `Unit` held in its parent's outcome,
    // whose `parent` pointer closes a cycle back to the parent).
    {
        let mut seen_containers: HashSet<usize> = HashSet::new();
        let mut newly_found: Vec<Task> = Vec::new();
        for guard in guards.iter().flatten() {
            let roots: Vec<&Value> = guard.values().collect();
            discover_tasks_in_values(
                &roots,
                &mut seen_containers,
                &mut seen_tasks,
                &mut newly_found,
            );
        }
        for t in newly_found.drain(..) {
            kept_tasks.push(t);
            expected_weaks.push(0);
        }
        let mut scan_idx = 0;
        while scan_idx < kept_tasks.len() {
            {
                let t = &kept_tasks[scan_idx];
                if let Some(outcome) = t.outcome()
                    && let Outcome::Done(v) = &*outcome
                {
                    discover_tasks_in_values(
                        &[v],
                        &mut seen_containers,
                        &mut seen_tasks,
                        &mut newly_found,
                    );
                }
                if let Some(parent) = t.task_parent() {
                    let ptr = parent.as_ptr() as usize;
                    if seen_tasks.insert(ptr)
                        && parent.is_finished()
                        && parent.live() == 0
                        && parent.is_slot_closed()
                        && parent.weak_count() == 0
                    {
                        newly_found.push(parent.clone());
                    }
                }
            }
            for t in newly_found.drain(..) {
                kept_tasks.push(t);
                expected_weaks.push(0);
            }
            scan_idx += 1;
        }
    }

    // Freeze candidate tasks (`COLLECTING` bit with zero active readers) so no external
    // thread can read or transfer a reference token out of a candidate task's `outcome`
    // during Phases 1-4.
    let mut task_guards: Vec<Option<TaskCycleGuard<'_>>> =
        kept_tasks.iter().map(|t| t.try_lock_for_cycle()).collect();

    // Phase 1: build the candidate container graph iteratively.
    let (dead_channels, dead_tasks) = {
        let mut nodes: Vec<Node<'_>> = Vec::new();
        let mut node_by_ptr: HashMap<usize, usize> = HashMap::new();
        let mut expand: Vec<usize> = Vec::new();

        for (kept_idx, guard) in guards.iter().enumerate() {
            if guard.is_some() {
                let id = nodes.len();
                node_by_ptr.insert(kept_channels[kept_idx].as_ptr() as usize, id);
                nodes.push(Node {
                    kind: NodeKind::Channel { kept_idx },
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
            }
        }
        for (kept_idx, guard) in task_guards.iter().enumerate() {
            if guard.is_some() {
                let id = nodes.len();
                node_by_ptr.insert(kept_tasks[kept_idx].as_ptr() as usize, id);
                nodes.push(Node {
                    kind: NodeKind::Task {
                        kept_idx,
                        expected_weak: expected_weaks[kept_idx],
                    },
                    internal_refs: 0,
                    edges: Vec::new(),
                });
                expand.push(id);
            }
        }

        while let Some(src) = expand.pop() {
            let kind = nodes[src].kind;
            match kind {
                NodeKind::Channel { kept_idx } => {
                    if let Some(guard) = guards[kept_idx].as_ref() {
                        for v in guard.values() {
                            visit_child(src, v, false, &mut nodes, &mut node_by_ptr, &mut expand);
                        }
                    }
                }
                NodeKind::Task { kept_idx, .. } => {
                    if let Some(guard) = task_guards[kept_idx].as_ref()
                        && let Outcome::Done(v) = guard.outcome()
                    {
                        // `TaskCycleGuard` blocks external readers of `outcome`, so
                        // `can_transfer` is `false`.
                        visit_child(src, v, false, &mut nodes, &mut node_by_ptr, &mut expand);
                    }
                    let t = &kept_tasks[kept_idx];
                    if let Some(parent) = t.task_parent()
                        && let Some(&dst) = node_by_ptr.get(&(parent.as_ptr() as usize))
                    {
                        // Rift code never clones `Task.parent` out into a `Value`, so
                        // `can_transfer` is `false`.
                        nodes[src].edges.push((dst, false));
                        nodes[dst].internal_refs += 1;
                    }
                }
                NodeKind::Fields(f) => {
                    for v in f.iter() {
                        visit_child(src, v, true, &mut nodes, &mut node_by_ptr, &mut expand);
                    }
                }
                NodeKind::List(l) => {
                    if let items::View::Values(vs) = l.view() {
                        for v in vs {
                            visit_child(src, v, true, &mut nodes, &mut node_by_ptr, &mut expand);
                        }
                    }
                }
                NodeKind::Map(m) => {
                    for (_, v) in m.iter() {
                        visit_child(src, v, true, &mut nodes, &mut node_by_ptr, &mut expand);
                    }
                }
                NodeKind::Func(f) => {
                    for v in &f.0.captures {
                        visit_child(src, v, true, &mut nodes, &mut node_by_ptr, &mut expand);
                    }
                }
            }
        }

        // Phase 2: Kahn's topological sort over token-transfer edges, then Acquire loads
        // of actual reference counts in topological order (parents before children).
        let n = nodes.len();
        let mut transfer_in_deg = vec![0usize; n];
        for node in &nodes {
            for &(dst, can_transfer) in &node.edges {
                if can_transfer {
                    transfer_in_deg[dst] += 1;
                }
            }
        }
        let mut kahn: VecDeque<usize> = (0..n).filter(|&u| transfer_in_deg[u] == 0).collect();
        let mut topo_order = Vec::with_capacity(n);
        while let Some(u) = kahn.pop_front() {
            topo_order.push(u);
            for &(v, can_transfer) in &nodes[u].edges {
                if can_transfer {
                    transfer_in_deg[v] -= 1;
                    if transfer_in_deg[v] == 0 {
                        kahn.push_back(v);
                    }
                }
            }
        }

        let mut live = vec![false; n];
        let mut live_queue: VecDeque<usize> = VecDeque::new();
        if !quiescent {
            for u in 0..n {
                if transfer_in_deg[u] > 0 {
                    live[u] = true;
                    live_queue.push_back(u);
                }
            }
        }

        let remaining = (0..n).filter(|&u| quiescent && transfer_in_deg[u] > 0);
        for u in topo_order.into_iter().chain(remaining) {
            let (actual_rc, collector_rc, weak_ok) = match nodes[u].kind {
                NodeKind::Channel { kept_idx } => {
                    let ch = &kept_channels[kept_idx];
                    (ch.count(), 1, ch.weak_count() == 1)
                }
                NodeKind::Task {
                    kept_idx,
                    expected_weak,
                } => {
                    let t = &kept_tasks[kept_idx];
                    (t.count(), 1, t.weak_count() == expected_weak)
                }
                NodeKind::Fields(f) => (f.count_acquire(), 0, true),
                NodeKind::List(l) => (l.count_acquire(), 0, true),
                NodeKind::Map(m) => (m.count_acquire(), 0, true),
                NodeKind::Func(f) => (f.count_acquire(), 0, true),
            };
            let expected_rc = nodes[u].internal_refs + collector_rc;
            debug_assert!(
                actual_rc >= expected_rc,
                "cycle collector counted more internal references ({expected_rc}) than actual count ({actual_rc})"
            );
            if (!weak_ok || actual_rc > expected_rc) && !live[u] {
                live[u] = true;
                live_queue.push_back(u);
            }
        }

        // Phase 3: propagate liveness along all directed edges.
        while let Some(u) = live_queue.pop_front() {
            for &(v, _) in &nodes[u].edges {
                if !live[v] {
                    live[v] = true;
                    live_queue.push_back(v);
                }
            }
        }

        let mut dead_channels = Vec::new();
        let mut dead_tasks = Vec::new();
        for (u, node) in nodes.iter().enumerate() {
            if !live[u] {
                match node.kind {
                    NodeKind::Channel { kept_idx } => dead_channels.push(kept_idx),
                    NodeKind::Task { kept_idx, .. } => dead_tasks.push(kept_idx),
                    _ => {}
                }
            }
        }
        (dead_channels, dead_tasks)
    };

    // Phase 4: break dead cycles. Borrows inside `nodes` have ended above.
    let mut drained_values = Vec::new();
    let mut broken = 0usize;
    for kept_idx in dead_channels {
        if let Some(guard) = guards[kept_idx].as_mut() {
            if !guard.is_empty() {
                broken += 1;
            }
            guard.drain_values(&mut drained_values);
        }
    }
    // Release every channel lock before taking task outcomes or returning values to drop.
    drop(guards);

    let mut drained_outcomes = Vec::new();
    if !dead_tasks.is_empty() {
        // Synchronize with prior Release drops (such as `WeakTask` drop of `JobId.tree`)
        // before mutating proven-dead `TaskData` outcomes.
        fence(Ordering::Acquire);
        for kept_idx in dead_tasks {
            if let Some(guard) = task_guards[kept_idx].as_mut() {
                // SAFETY: Phases 2-3 proved no other thread holds a strong or weak
                // reference to this finished `TaskData`, `nodes` has already been dropped,
                // and `TaskCycleGuard` holds exclusive `COLLECTING` access with 0 readers.
                if let Some(outcome) = unsafe { guard.take_dead_outcome() } {
                    if matches!(outcome, Outcome::Done(_)) {
                        broken += 1;
                    }
                    drained_outcomes.push(outcome);
                }
            }
        }
    }
    // Release `COLLECTING` on every live task guard before returning values to drop.
    drop(task_guards);

    CollectedWork {
        broken,
        _drained_values: drained_values,
        _drained_outcomes: drained_outcomes,
        _kept_channels: kept_channels,
        _kept_tasks: kept_tasks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::{Attempt, ChannelId, Op, Turn};
    use crate::tasks::TaskId;
    use crate::value::{Callee, Fields, Func, Items, Key, Map, Outcome, Task};

    fn ch_id(k: u32) -> ChannelId {
        ChannelId {
            maker: TaskId::root(),
            k,
        }
    }

    fn send(c: &Channel, v: Value) {
        let (a, _) = c.attempt(Op::Send(v), Turn::Any, false);
        assert!(
            matches!(a, Attempt::Done(_)),
            "unexpected send result: {a:?}"
        );
    }

    #[test]
    fn self_referential_channel_is_collected_mid_run() {
        let cycles = Cycles::new();
        let ch = Channel::new(ch_id(1), 2);
        let probe = Value::text("self-cycle-payload");
        send(
            &ch,
            Value::Record(Fields::from(vec![Value::handle(ch.clone()), probe.clone()])),
        );
        cycles.register_channel(&ch);
        assert_eq!(probe.count(), Some(2));

        // Still externally referenced: must NOT be collected.
        assert_eq!(cycles.collect_now(false), 0);
        assert_eq!(cycles.tracked_live(), 1);
        assert_eq!(probe.count(), Some(2));

        // Drop the external reference: only the self-cycle remains.
        drop(ch);
        assert_eq!(probe.count(), Some(2));
        assert_eq!(cycles.collect_now(false), 1);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe.count(), Some(1));
    }

    #[test]
    fn mutual_channel_cycle_through_record_list_map_and_closure_is_collected() {
        let cycles = Cycles::new();
        let a = Channel::new(ch_id(1), 2);
        let b = Channel::new(ch_id(2), 2);
        let probe = Value::text("mutual-payload");

        let rec = Value::Record(Fields::from(vec![Value::handle(b.clone()), probe.clone()]));
        let mut list = Items::new();
        list.push(rec);
        let mut map = Map::with_capacity(1);
        map.make_mut()
            .insert(Key(Value::text("k")), Value::List(list));
        let closure = Value::Func(Func::new(Callee::Named(0), vec![Value::Map(map)]));

        send(&a, closure);
        send(&b, Value::handle(a.clone()));
        cycles.register_channel(&a);
        cycles.register_channel(&b);

        drop(a);
        drop(b);
        assert_eq!(probe.count(), Some(2));
        assert_eq!(cycles.tracked_live(), 2);

        assert!(cycles.collect_now(false) >= 2);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe.count(), Some(1));
    }

    #[test]
    fn live_record_wrapping_cyclic_channel_keeps_cycle_alive() {
        // Adversarial case: `c -> r -> c`, and external code holds ONLY `r` (not `c`!).
        // `c.strong_count` equals `internal_refs[c]` (1), while `r.count` is 2 > 1.
        // Collector MUST keep `c` intact until `r` is dropped.
        let cycles = Cycles::new();
        let c = Channel::new(ch_id(1), 2);
        let r = Value::Record(Fields::from(vec![Value::handle(c.clone())]));
        send(&c, r.clone());
        cycles.register_channel(&c);

        drop(c);
        assert_eq!(cycles.collect_now(false), 0);
        assert_eq!(cycles.tracked_live(), 1);
        assert_eq!(r.count(), Some(2));

        // Extract `c` back through `r` and verify the channel still holds `r`, untouched!
        let c_live = match &r {
            Value::Record(f) => match &f[0] {
                Value::Handle(h) => h.get::<Channel>().unwrap().clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        let (a, _) = c_live.attempt(Op::Receive, Turn::Any, false);
        assert!(matches!(a, Attempt::Done(d) if d.received.is_some()));
        // Re-insert `r` to restore the cycle, drop both external refs, then collect.
        send(&c_live, r.clone());
        drop(c_live);
        drop(r);
        assert_eq!(cycles.collect_now(false), 1);
        assert_eq!(cycles.tracked_live(), 0);
    }

    #[test]
    fn task_and_channel_mutual_cycle_is_collected_mid_run() {
        let cycles = Cycles::new();
        let c = Channel::new(ch_id(1), 2);
        let probe = Value::text("task-channel-payload");
        let t = Task::done(Value::Record(Fields::from(vec![
            Value::handle(c.clone()),
            probe.clone(),
        ])));

        send(&c, Value::handle(t.clone()));
        cycles.register_channel(&c);
        cycles.register_task(&t);

        drop(c);
        drop(t);
        assert_eq!(probe.count(), Some(2));
        assert_eq!(cycles.tracked_live(), 2);

        assert!(cycles.collect_now(false) >= 1);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe.count(), Some(1));
    }

    #[test]
    fn task_parent_child_cycle_is_collected_mid_run() {
        // Parent task `p` finishes returning child task `c` (whose `parent` is `p`),
        // with NO channel involved.
        let cycles = Cycles::new();
        let probe = Value::text("parent-child-payload");
        let make_job = |k: u32| crate::tasks::Job {
            func: 0,
            args: Vec::new(),
            id: crate::tasks::JobId {
                parent: TaskId::root(),
                k,
                tree: None,
            },
            depth: 0,
            spawn: (0, crate::span::Span::new(0, 0)),
            code: None,
        };
        let p = Task::pending_in_tree(make_job(1), None, 1);
        let c = Task::pending_in_tree(make_job(2), Some(p.clone()), 2);
        // Take & drop both jobs (releasing `JobId.tree` weak refs) and finish both tasks.
        drop(p.take_job());
        drop(c.take_job());
        let _ = c.finish(Outcome::Done(probe.clone()));
        c.release_live_quiet();
        let _ = p.finish(Outcome::Done(Value::handle(c.clone())));
        p.release_live_quiet();

        // Only `p` has a container outcome (`c` returned `Text` and is discovered via `p`).
        cycles.register_task(&p);
        drop(p);
        drop(c);

        assert_eq!(probe.count(), Some(2));
        assert_eq!(cycles.tracked_live(), 1);
        assert!(cycles.collect_now(false) >= 1);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe.count(), Some(1));
    }

    #[test]
    fn deep_cyclic_record_chain_collects_without_stack_overflow() {
        let cycles = Cycles::new();
        let c = Channel::new(ch_id(1), 2);
        let probe = Value::text("deep-payload");
        let depth = if cfg!(miri) { 60 } else { 5_000 };
        let mut v = Value::Record(Fields::from(vec![Value::handle(c.clone()), probe.clone()]));
        for _ in 0..depth {
            v = Value::Record(Fields::from(vec![v]));
        }
        send(&c, v);
        cycles.register_channel(&c);
        drop(c);

        assert_eq!(probe.count(), Some(2));
        assert_eq!(cycles.collect_now(false), 1);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe.count(), Some(1));
    }

    #[test]
    fn amortized_threshold_bounds_cyclic_channels_in_a_loop() {
        let cycles = Cycles::new();
        let iters = if cfg!(miri) { 160 } else { 1_000 };
        let mut probes = Vec::with_capacity(iters);
        for i in 0..iters {
            let c = Channel::new(ch_id(i as u32 + 1), 1);
            let probe = Value::text("loop-payload");
            send(
                &c,
                Value::Record(Fields::from(vec![Value::handle(c.clone()), probe.clone()])),
            );
            probes.push(probe);
            cycles.register_channel(&c);
        }
        // Most earlier cycles were already freed mid-loop!
        let still_live = probes.iter().filter(|p| p.count() == Some(2)).count();
        assert!(
            still_live < MIN_THRESHOLD,
            "expected mid-run collection to keep live cycles below {MIN_THRESHOLD}, found {still_live}"
        );
        // End-of-run sweep frees the remaining tail.
        cycles.collect_at_end();
        assert_eq!(probes.iter().filter(|p| p.count() == Some(2)).count(), 0);
        assert_eq!(cycles.tracked_live(), 0);
    }

    #[test]
    fn concurrent_token_transfer_never_frees_live_channel() {
        // Stress test the exact race: Thread 2 holds `r = Record([c])` where `c` also
        // holds `r`, repeatedly clones `c` out of `r`, drops `r`, recreates/keeps live
        // access, while Thread 1 hammers `collect_now(false)`.
        let cycles = Cycles::new();
        let rounds = if cfg!(miri) { 30 } else { 2_000 };
        let c = Channel::new(ch_id(1), 2);
        let r = Value::Record(Fields::from(vec![Value::handle(c.clone())]));
        send(&c, r.clone());
        cycles.register_channel(&c);
        drop(c);

        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let cycles_ref = &cycles;
            let done_ref = &done;
            let gc = s.spawn(move || {
                while !done_ref.load(Ordering::Relaxed) {
                    assert_eq!(
                        cycles_ref.collect_now(false),
                        0,
                        "live channel was mistakenly collected!"
                    );
                    std::thread::yield_now();
                }
            });
            let mut cur_r = r;
            for _ in 0..rounds {
                // Transfer external token from `cur_r` -> `c_local` -> drop `cur_r`.
                let c_local = match &cur_r {
                    Value::Record(f) => match &f[0] {
                        Value::Handle(h) => h.get::<Channel>().unwrap().clone(),
                        _ => unreachable!(),
                    },
                    _ => unreachable!(),
                };
                drop(cur_r);
                // Channel MUST still have `r` intact!
                let (a, _) = c_local.attempt(Op::Receive, Turn::Any, false);
                let got = match a {
                    Attempt::Done(d) => d.received.expect("live channel was emptied!"),
                    other => panic!("unexpected receive: {other:?}"),
                };
                send(&c_local, got.clone());
                cur_r = got;
                drop(c_local);
            }
            done.store(true, Ordering::Relaxed);
            gc.join().unwrap();
            drop(cur_r);
        });
        // Once all external references are dropped, the cycle IS collected.
        assert_eq!(cycles.collect_now(false), 1);
    }

    #[test]
    fn task_self_cycle_and_mutual_task_cycle_are_collected_mid_run() {
        // Reproduces `tests/cycle_memory.rs`'s `result`: a finished task whose outcome
        // holds a record/variant pointing back to itself, plus two tasks pointing to each
        // other — both collected mid-run (`quiescent = false`) via `TaskCycleGuard`.
        let cycles = Cycles::new();
        let probe1 = Value::text("task-self-payload");
        let make_job = |k: u32| crate::tasks::Job {
            func: 0,
            args: Vec::new(),
            id: crate::tasks::JobId {
                parent: TaskId::root(),
                k,
                tree: None,
            },
            depth: 0,
            spawn: (0, crate::span::Span::new(0, 0)),
            code: None,
        };
        let t = Task::pending_in_tree(make_job(1), None, 1);
        drop(t.take_job());
        let me = Value::Record(Fields::from(vec![
            Value::Variant(1, Some(Fields::from(vec![Value::handle(t.clone())]))),
            probe1.clone(),
        ]));
        let _ = t.finish(Outcome::Done(me));
        t.release_live_quiet();
        cycles.register_task(&t);
        drop(t);
        assert_eq!(probe1.count(), Some(2));
        assert_eq!(cycles.collect_now(false), 1);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe1.count(), Some(1));

        // Mutual task cycle: `a.outcome -> b` and `b.outcome -> a`.
        let probe2 = Value::text("mutual-task-payload");
        let a = Task::pending_in_tree(make_job(2), None, 2);
        let b = Task::pending_in_tree(make_job(3), None, 3);
        drop(a.take_job());
        drop(b.take_job());
        let _ = a.finish(Outcome::Done(Value::Record(Fields::from(vec![
            Value::handle(b.clone()),
            probe2.clone(),
        ]))));
        a.release_live_quiet();
        let _ = b.finish(Outcome::Done(Value::handle(a.clone())));
        b.release_live_quiet();
        cycles.register_task(&a);
        cycles.register_task(&b);
        drop(a);
        drop(b);
        assert_eq!(probe2.count(), Some(2));
        assert_eq!(cycles.collect_now(false), 2);
        assert_eq!(cycles.tracked_live(), 0);
        assert_eq!(probe2.count(), Some(1));
    }

    #[test]
    fn concurrent_task_outcome_read_never_frees_live_task() {
        let cycles = Cycles::new();
        let rounds = if cfg!(miri) { 30 } else { 2_000 };
        let make_job = |k: u32| crate::tasks::Job {
            func: 0,
            args: Vec::new(),
            id: crate::tasks::JobId {
                parent: TaskId::root(),
                k,
                tree: None,
            },
            depth: 0,
            spawn: (0, crate::span::Span::new(0, 0)),
            code: None,
        };
        let t = Task::pending_in_tree(make_job(1), None, 1);
        drop(t.take_job());
        let me = Value::Record(Fields::from(vec![Value::handle(t.clone())]));
        let _ = t.finish(Outcome::Done(me));
        t.release_live_quiet();
        cycles.register_task(&t);

        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let cycles_ref = &cycles;
            let done_ref = &done;
            let gc = s.spawn(move || {
                while !done_ref.load(Ordering::Relaxed) {
                    assert_eq!(cycles_ref.collect_now(false), 0);
                    std::thread::yield_now();
                }
            });
            let mut cur = t;
            for _ in 0..rounds {
                let next = match cur.outcome().as_deref() {
                    Some(Outcome::Done(Value::Record(f))) => match &f[0] {
                        Value::Handle(h) => h.get::<Task>().unwrap().clone(),
                        _ => unreachable!(),
                    },
                    other => panic!("live cyclic task lost its outcome: {other:?}"),
                };
                drop(cur);
                cur = next;
            }
            done.store(true, Ordering::Relaxed);
            gc.join().unwrap();
            drop(cur);
        });
        assert_eq!(cycles.collect_now(false), 1);
        assert_eq!(cycles.tracked_live(), 0);
    }
}
