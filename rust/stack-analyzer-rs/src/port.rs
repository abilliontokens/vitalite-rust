//! The Rust port of the stack aggregation in
//! `base-api/src/main/java/com/tonic/services/profiler/recording/StackAnalyzer.java`
//! (`addCpuSample`/`addNativeSample`/`addAllocation`/`addLockWait`/`results`), driven
//! through the flattened events the seam builds (`Frame` lists per event, decode-half
//! `JFRMethodRecorder` stays Java).
//!
//! Production code (`rust/host/jni`) calls [`analyze`]; the seam export [`scenario`]
//! parses the scenario JSON, runs [`analyze`], and writes the results JSON in the exact
//! shape the seam writes. Children keep insertion order; the sorted views (methods by
//! self, callers/callees by count, allocations/waits by bytes) are stable sorts over
//! insertion order — the Java `HashMap` tie order is the documented deviation.
//! `long` sums wrap as Java's do; the `int` counters wrap as Java `int`s do.

#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// One Java frame (`StackAnalyzer.Frame`): class and method names.
#[derive(Debug, Clone)]
pub struct Frame {
    pub class_name: String,
    pub method_name: String,
}

impl Frame {
    fn key(&self) -> String {
        format!("{}.{}", self.class_name, self.method_name)
    }

    fn package_name(&self) -> &str {
        match self.class_name.rfind('.') {
            Some(dot) if dot > 0 => &self.class_name[..dot],
            _ => "",
        }
    }
}

/// One recording event kind, flattened from the JFR decode.
#[derive(Debug, Clone)]
pub enum EventKind {
    Cpu {
        truncated: bool,
    },
    Native,
    Alloc {
        object_class: String,
        bytes: i64,
    },
    LockWait {
        thread: String,
        lock: String,
        nanos: i64,
    },
}

/// One event with its stack, innermost frame first.
#[derive(Debug, Clone)]
pub struct Event {
    pub kind: EventKind,
    pub frames: Vec<Frame>,
}

/// Per-method counts (`MethodStats` self/total): key, self samples, total samples.
#[derive(Debug, Clone)]
pub struct MethodCount(pub String, pub i32, pub i32);

/// A call-tree node (`CallTreeNode`): totals plus caller/callee counts for method nodes.
#[derive(Debug, Clone)]
pub struct TreeNode {
    pub method: String,
    pub class_name: String,
    pub package: String,
    pub total: i32,
    pub self_samples: i32,
    pub children: Vec<TreeNode>,
    pub sim: HashSim,
}

impl TreeNode {
    fn root() -> Self {
        TreeNode {
            method: "(all)".to_string(),
            class_name: String::new(),
            package: String::new(),
            total: 0,
            self_samples: 0,
            children: Vec::new(),
            sim: HashSim::new(),
        }
    }

    fn child(&mut self, key: &str, frame: &Frame) -> &mut TreeNode {
        let at = self.sim.touch(key);
        if at == self.children.len() {
            self.children.push(TreeNode {
                method: frame.method_name.clone(),
                class_name: frame.class_name.clone(),
                package: frame.package_name().to_string(),
                total: 0,
                self_samples: 0,
                children: Vec::new(),
                sim: HashSim::new(),
            });
        }
        &mut self.children[at]
    }
}

/// A flame-graph node (`FlameGraphNode`).
#[derive(Debug, Clone)]
pub struct FlameNode {
    pub method: String,
    pub class_name: String,
    pub package: String,
    pub samples: i64,
    pub children: Vec<FlameNode>,
    index: HashMap<String, usize>,
}

impl FlameNode {
    fn root() -> Self {
        FlameNode {
            method: "(all)".to_string(),
            class_name: String::new(),
            package: String::new(),
            samples: 0,
            children: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn child(&mut self, frame: &Frame) -> &mut FlameNode {
        let key = frame.key();
        let at = *self.index.entry(key).or_insert_with(|| {
            self.children.push(FlameNode {
                method: frame.method_name.clone(),
                class_name: frame.class_name.clone(),
                package: frame.package_name().to_string(),
                samples: 0,
                children: Vec::new(),
                index: HashMap::new(),
            });
            self.children.len() - 1
        });
        &mut self.children[at]
    }
}

/// One method's node with its callers and callees (`CallTreeNode` in `methodNodes`).
#[derive(Debug, Clone)]
pub struct MethodNode {
    pub key: String,
    pub class_name: String,
    pub method_name: String,
    pub package_name: String,
    pub self_samples: i32,
    pub total_samples: i32,
    pub callers: Vec<(String, i32)>,
    pub callees: Vec<(String, i32)>,
    pub callers_sim: HashSim,
    pub callees_sim: HashSim,
    caller_counts: Vec<i32>,
    callee_counts: Vec<i32>,
}

/// Allocation totals by class and by site (`MethodTimingResults.Allocations`).
#[derive(Debug, Clone)]
pub struct Allocations {
    pub total_bytes: i64,
    pub by_class: Vec<(String, i64, i64)>,
    pub by_site: Vec<(String, i64, i64)>,
}

/// Lock-wait totals (`MethodTimingResults.LockWaits`): key, total nanos, count, max.
#[derive(Debug, Clone)]
pub struct LockWaits {
    pub waits: Vec<(String, i64, i64, i64)>,
}

/// The analysis of one recording (`MethodTimingResults`, flattened for the seam JSON).
#[derive(Debug, Clone)]
pub struct Results {
    pub total_samples: i32,
    pub truncated_samples: i32,
    pub native_samples: i32,
    pub sample_period_ms: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub methods: Vec<MethodCount>,
    pub native_methods: Vec<MethodCount>,
    pub flame: FlameNode,
    pub call_tree: TreeNode,
    pub callers_tree: TreeNode,
    pub method_nodes: Vec<MethodNode>,
    pub allocations: Option<Allocations>,
    pub lock_waits: Option<LockWaits>,
    pub stats_seq: Vec<String>,
    pub native_seq: Vec<String>,
    pub nodes_seq: Vec<String>,
    pub alloc_class_seq: Vec<String>,
    pub alloc_site_seq: Vec<String>,
    pub lock_seq: Vec<String>,
}

/// JDK 11 `HashMap` iteration-order simulator for the `computeIfAbsent`/`merge` paths
/// every analyzer map uses: prepend-on-new-key, the entry resize check
/// (`size > threshold` resizes before lookup, even for existing keys), and doubling
/// resize with order-preserving split. Below capacity 64 a bin reaching 8 also resizes
/// (Java's treeify attempt); at capacity >= 64 Java treeifies the bin into a red-black
/// tree instead and iteration follows its `next`-chain — the port keeps list order
/// there, the one remaining deviation (differentially probed against the real JDK 11
/// HashMap: exact on 300 generated scenarios, diverging only inside forced tree bins;
/// no recorded case reaches one).
#[derive(Debug, Clone, Default)]
pub struct HashSim {
    cap: usize,
    thr: usize,
    buckets: Vec<Vec<usize>>,
    pub keys: Vec<String>,
    pub trailing: Vec<usize>,
    index: HashMap<String, usize>,
}

impl HashSim {
    fn new() -> Self {
        HashSim {
            cap: 16,
            thr: 12,
            buckets: vec![Vec::new(); 16],
            ..Self::default()
        }
    }

    fn spread(key: &str) -> u32 {
        let h = key
            .encode_utf16()
            .fold(0u32, |h, u| h.wrapping_mul(31).wrapping_add(u32::from(u)));
        h ^ (h >> 16)
    }

    fn resize(&mut self) {
        let new_cap = self.cap * 2;
        self.thr *= 2;
        let mut new_buckets: Vec<Vec<usize>> = vec![Vec::new(); new_cap];
        for chain in std::mem::take(&mut self.buckets) {
            for &i in &chain {
                let at = (Self::spread(&self.keys[i]) as usize) & (new_cap - 1);
                new_buckets[at].push(i);
            }
        }
        self.buckets = new_buckets;
        self.cap = new_cap;
    }

    fn touch(&mut self, key: &str) -> usize {
        let over = self.keys.len() > self.thr;
        if over {
            self.resize();
        }
        if let Some(&idx) = self.index.get(key) {
            if over {
                self.trailing.push(idx);
            }
            return idx;
        }
        self.trailing.clear();
        let h = Self::spread(key);
        let b = (h as usize) & (self.cap - 1);
        let idx = self.keys.len();
        self.keys.push(key.to_string());
        self.index.insert(key.to_string(), idx);
        self.buckets[b].insert(0, idx);
        if self.buckets[b].len() >= 8 && self.cap < 64 {
            self.resize();
        }
        idx
    }
}

fn touch_sequence(sim: &HashSim) -> Vec<String> {
    let mut seq = sim.keys.clone();
    seq.extend(sim.trailing.iter().map(|&i| sim.keys[i].clone()));
    seq
}

fn includes(filter_mode: i32, filter: &str, class_name: &str) -> bool {
    match filter_mode {
        1 => filter.is_empty() || class_name.starts_with(filter),
        2 => filter.is_empty() || class_name == filter,
        _ => true,
    }
}

/// Port of the `StackAnalyzer` aggregation: `filter_mode` 0 ALL, 1 PACKAGE, 2 CLASS
/// (the `JFRMethodRecorder.matchesFilter` predicate), then `results(...)`'s gating.
#[allow(clippy::too_many_arguments)]
pub fn analyze(
    filter_mode: i32,
    filter: &str,
    events: &[Event],
    sample_period_ms: i64,
    start_ms: i64,
    end_ms: i64,
    allocations_recorded: bool,
    locks_recorded: bool,
) -> Results {
    fn bump(sim: &mut HashSim, counts: &mut Vec<i32>, key: &str) {
        let at = sim.touch(key);
        if at == counts.len() {
            counts.push(1);
        } else {
            counts[at] = counts[at].wrapping_add(1);
        }
    }
    let (mut stats_sim, mut stats) = (HashSim::new(), Vec::<MethodCount>::new());
    let (mut native_sim, mut native_stats) = (HashSim::new(), Vec::<MethodCount>::new());
    let (mut nodes_sim, mut nodes) = (HashSim::new(), Vec::<MethodNode>::new());
    let mut flame = FlameNode::root();
    let mut call_tree = TreeNode::root();
    let mut callers_tree = TreeNode::root();
    let mut samples: i32 = 0;
    let mut truncated_samples: i32 = 0;
    let mut native_samples: i32 = 0;
    let mut allocated_bytes: i64 = 0;
    let mut by_class_sim = HashSim::new();
    let mut by_class: Vec<(i64, i64)> = Vec::new();
    let mut by_site_sim = HashSim::new();
    let mut by_site: Vec<(i64, i64)> = Vec::new();
    let mut waits_sim = HashSim::new();
    let mut waits: Vec<(i64, i64, i64)> = Vec::new();

    for event in events {
        let frames = &event.frames;
        match &event.kind {
            EventKind::Cpu { truncated } => {
                samples = samples.wrapping_add(1);
                if *truncated {
                    truncated_samples = truncated_samples.wrapping_add(1);
                }
                let mut shown: Vec<usize> = Vec::new();
                let mut counted: HashSet<String> = HashSet::new();
                for (index, frame) in frames.iter().enumerate() {
                    if !includes(filter_mode, filter, &frame.class_name) {
                        continue;
                    }
                    shown.push(index);
                    let key = frame.key();
                    let at = stats_sim.touch(&key);
                    if at == stats.len() {
                        stats.push(MethodCount(key.clone(), 0, 0));
                    }
                    let node_at = nodes_sim.touch(&key);
                    if node_at == nodes.len() {
                        nodes.push(MethodNode {
                            key: key.clone(),
                            class_name: frame.class_name.clone(),
                            method_name: frame.method_name.clone(),
                            package_name: frame.package_name().to_string(),
                            self_samples: 0,
                            total_samples: 0,
                            callers: Vec::new(),
                            callees: Vec::new(),
                            callers_sim: HashSim::new(),
                            callees_sim: HashSim::new(),
                            caller_counts: Vec::new(),
                            callee_counts: Vec::new(),
                        });
                    }
                    if index == 0 {
                        stats[at].1 = stats[at].1.wrapping_add(1);
                        nodes[node_at].self_samples = nodes[node_at].self_samples.wrapping_add(1);
                    }
                    if counted.insert(key) {
                        stats[at].2 = stats[at].2.wrapping_add(1);
                        nodes[node_at].total_samples = nodes[node_at].total_samples.wrapping_add(1);
                    }
                }
                let mut pairs: HashSet<String> = HashSet::new();
                for index in 0..frames.len().saturating_sub(1) {
                    let callee = &frames[index];
                    let caller = &frames[index + 1];
                    if includes(filter_mode, filter, &callee.class_name)
                        && includes(filter_mode, filter, &caller.class_name)
                    {
                        let caller_key = caller.key();
                        let callee_key = callee.key();
                        if pairs.insert(format!("{caller_key}\u{0}{callee_key}")) {
                            let callee_at = nodes_sim.index.get(&callee_key).copied().unwrap_or(0);
                            {
                                let node = &mut nodes[callee_at];
                                bump(&mut node.callers_sim, &mut node.caller_counts, &caller_key);
                            }
                            let caller_at = nodes_sim.index.get(&caller_key).copied().unwrap_or(0);
                            {
                                let node = &mut nodes[caller_at];
                                bump(&mut node.callees_sim, &mut node.callee_counts, &callee_key);
                            }
                        }
                    }
                }
                if shown.is_empty() {
                    continue;
                }
                let top_shown = shown[0] == 0;
                flame.samples = flame.samples.wrapping_add(1);
                call_tree.total = call_tree.total.wrapping_add(1);
                callers_tree.total = callers_tree.total.wrapping_add(1);
                let mut flame_node = &mut flame;
                let mut down = &mut call_tree;
                for &frame_index in shown.iter().rev() {
                    let frame = &frames[frame_index];
                    flame_node = flame_node.child(frame);
                    flame_node.samples = flame_node.samples.wrapping_add(1);
                    down = down.child(&frame.key(), frame);
                    down.total = down.total.wrapping_add(1);
                    if frame_index == shown[0] && top_shown {
                        down.self_samples = down.self_samples.wrapping_add(1);
                    }
                }
                let mut up = &mut callers_tree;
                for &frame_index in &shown {
                    let frame = &frames[frame_index];
                    up = up.child(&frame.key(), frame);
                    up.total = up.total.wrapping_add(1);
                    if frame_index == shown[0] && top_shown {
                        up.self_samples = up.self_samples.wrapping_add(1);
                    }
                }
            }
            EventKind::Native => {
                native_samples = native_samples.wrapping_add(1);
                let mut counted: HashSet<String> = HashSet::new();
                for (index, frame) in frames.iter().enumerate() {
                    if index > 0 && !includes(filter_mode, filter, &frame.class_name) {
                        continue;
                    }
                    let key = frame.key();
                    let at = native_sim.touch(&key);
                    if at == native_stats.len() {
                        native_stats.push(MethodCount(key.clone(), 0, 0));
                    }
                    if index == 0 {
                        native_stats[at].1 = native_stats[at].1.wrapping_add(1);
                    }
                    if counted.insert(key) {
                        native_stats[at].2 = native_stats[at].2.wrapping_add(1);
                    }
                }
            }
            EventKind::Alloc {
                object_class,
                bytes,
            } => {
                allocated_bytes = allocated_bytes.wrapping_add(*bytes);
                let class_at = by_class_sim.touch(object_class);
                if class_at == by_class.len() {
                    by_class.push((0, 0));
                }
                by_class[class_at].0 = by_class[class_at].0.wrapping_add(*bytes);
                by_class[class_at].1 = by_class[class_at].1.wrapping_add(1);
                let site = frames
                    .iter()
                    .find(|frame| includes(filter_mode, filter, &frame.class_name))
                    .map_or_else(|| "(outside the filter)".to_string(), Frame::key);
                let site_at = by_site_sim.touch(&site);
                if site_at == by_site.len() {
                    by_site.push((0, 0));
                }
                by_site[site_at].0 = by_site[site_at].0.wrapping_add(*bytes);
                by_site[site_at].1 = by_site[site_at].1.wrapping_add(1);
            }
            EventKind::LockWait {
                thread,
                lock,
                nanos,
            } => {
                let where_stack = frames[..frames.len().min(6)]
                    .iter()
                    .map(Frame::key)
                    .collect::<Vec<_>>()
                    .join(" < ");
                let wkey = format!("{thread}\u{0}{lock}\u{0}{where_stack}");
                let at = waits_sim.touch(&wkey);
                if at == waits.len() {
                    waits.push((*nanos, 1, (*nanos).max(0)));
                } else {
                    waits[at].0 = waits[at].0.wrapping_add(*nanos);
                    waits[at].1 = waits[at].1.wrapping_add(1);
                    if *nanos > waits[at].2 {
                        waits[at].2 = *nanos;
                    }
                }
            }
        }
    }

    let mut methods: Vec<MethodCount> = stats_sim
        .buckets
        .iter()
        .flatten()
        .copied()
        .map(|i| stats[i].clone())
        .collect();
    methods.sort_by_key(|m| Reverse(m.1));
    let mut native_methods: Vec<MethodCount> = native_sim
        .buckets
        .iter()
        .flatten()
        .copied()
        .map(|i| native_stats[i].clone())
        .collect();
    native_methods.sort_by_key(|m| Reverse(m.1));
    let mut ordered_nodes: Vec<MethodNode> = nodes_sim
        .buckets
        .iter()
        .flatten()
        .copied()
        .map(|i| nodes[i].clone())
        .collect();
    for node in &mut ordered_nodes {
        let callers: Vec<(String, i32)> = node
            .callers_sim
            .buckets
            .iter()
            .flatten()
            .copied()
            .map(|i| (node.callers_sim.keys[i].clone(), node.caller_counts[i]))
            .collect();
        node.callers = callers;
        node.callers.sort_by_key(|(_, c)| Reverse(*c));
        let callees: Vec<(String, i32)> = node
            .callees_sim
            .buckets
            .iter()
            .flatten()
            .copied()
            .map(|i| (node.callees_sim.keys[i].clone(), node.callee_counts[i]))
            .collect();
        node.callees = callees;
        node.callees.sort_by_key(|(_, c)| Reverse(*c));
    }
    fn ordered_rows(sim: &HashSim, sums: &[(i64, i64)]) -> Vec<(String, i64, i64)> {
        let mut v: Vec<(String, i64, i64)> = sim
            .buckets
            .iter()
            .flatten()
            .copied()
            .map(|i| (sim.keys[i].clone(), sums[i].0, sums[i].1))
            .collect();
        v.sort_by_key(|r| Reverse(r.1));
        v
    }
    let by_class_out = ordered_rows(&by_class_sim, &by_class);
    let by_site_out = ordered_rows(&by_site_sim, &by_site);
    let mut waits_out: Vec<(String, i64, i64, i64)> = waits_sim
        .buckets
        .iter()
        .flatten()
        .copied()
        .map(|i| {
            (
                waits_sim.keys[i].clone(),
                waits[i].0,
                waits[i].1,
                waits[i].2,
            )
        })
        .collect();
    waits_out.sort_by_key(|r| Reverse(r.1));
    fn reorder(node: &mut TreeNode) {
        let ord: Vec<usize> = node.sim.buckets.iter().flatten().copied().collect();
        if !ord.is_empty() {
            let old = std::mem::take(&mut node.children);
            node.children = ord.iter().map(|&i| old[i].clone()).collect();
        }
        for child in &mut node.children {
            reorder(child);
        }
    }
    reorder(&mut call_tree);
    reorder(&mut callers_tree);

    Results {
        total_samples: samples,
        truncated_samples,
        native_samples,
        sample_period_ms,
        start_ms,
        end_ms,
        methods,
        native_methods,
        flame,
        call_tree,
        callers_tree,
        method_nodes: ordered_nodes,
        allocations: allocations_recorded.then_some(Allocations {
            total_bytes: allocated_bytes,
            by_class: by_class_out,
            by_site: by_site_out,
        }),
        lock_waits: locks_recorded.then_some(LockWaits { waits: waits_out }),
        stats_seq: touch_sequence(&stats_sim),
        native_seq: touch_sequence(&native_sim),
        nodes_seq: touch_sequence(&nodes_sim),
        alloc_class_seq: touch_sequence(&by_class_sim),
        alloc_site_seq: touch_sequence(&by_site_sim),
        lock_seq: touch_sequence(&waits_sim),
    }
}

/// `SeamJson.escapeString`: quote, backslash, and every UTF-16 code unit below 0x20 or
/// above 0x7E as a lowercase `\uXXXX` escape.
fn push_escaped(out: &mut String, value: &str) {
    out.push('"');
    for unit in value.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(unit as u8 as char),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

enum Field<'a> {
    Num(i64),
    Str(&'a str),
    Raw(String),
}

fn object(fields: &[(&str, Field<'_>)]) -> String {
    let mut out = String::from("{");
    for (index, (key, field)) in fields.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        push_escaped(&mut out, key);
        out.push(':');
        match field {
            Field::Num(value) => out.push_str(&value.to_string()),
            Field::Str(value) => push_escaped(&mut out, value),
            Field::Raw(value) => out.push_str(value),
        }
    }
    out.push('}');
    out
}

fn objects<T, const N: usize>(
    items: &[T],
    fields: impl Fn(&T) -> [(&str, Field<'_>); N],
) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&object(&fields(item)));
    }
    out.push(']');
    out
}

fn joined<T>(items: &[T], render: impl Fn(&T) -> String) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&render(item));
    }
    out.push(']');
    out
}

fn flame_object(node: &FlameNode) -> String {
    object(&[
        ("method", Field::Str(&node.method)),
        ("className", Field::Str(&node.class_name)),
        ("package", Field::Str(&node.package)),
        ("samples", Field::Num(node.samples)),
        ("children", Field::Raw(joined(&node.children, flame_object))),
    ])
}

fn tree_object(node: &TreeNode) -> String {
    object(&[
        ("method", Field::Str(&node.method)),
        ("className", Field::Str(&node.class_name)),
        ("package", Field::Str(&node.package)),
        ("total", Field::Num(i64::from(node.total))),
        ("self", Field::Num(i64::from(node.self_samples))),
        ("children", Field::Raw(joined(&node.children, tree_object))),
    ])
}

fn pairs_string(pairs: &[(String, i32)]) -> String {
    joined(pairs, |pair| {
        let mut s = String::from("[");
        push_escaped(&mut s, &pair.0);
        s.push(',');
        s.push_str(&pair.1.to_string());
        s.push(']');
        s
    })
}

fn rows_string(rows: &[(String, i64, i64)]) -> String {
    joined(rows, |row| {
        let mut s = String::from("[");
        push_escaped(&mut s, &row.0);
        s.push(',');
        s.push_str(&row.1.to_string());
        s.push(',');
        s.push_str(&row.2.to_string());
        s.push(']');
        s
    })
}

fn write_results(out: &mut String, results: &Results) {
    let methods = objects(&results.methods, |m| {
        [
            ("key", Field::Str(&m.0)),
            ("self", Field::Num(i64::from(m.1))),
            ("total", Field::Num(i64::from(m.2))),
        ]
    });
    let native_methods = objects(&results.native_methods, |m| {
        [
            ("key", Field::Str(&m.0)),
            ("self", Field::Num(i64::from(m.1))),
            ("total", Field::Num(i64::from(m.2))),
        ]
    });
    let method_nodes = objects(&results.method_nodes, |node| {
        [
            ("key", Field::Str(&node.key)),
            ("className", Field::Str(&node.class_name)),
            ("methodName", Field::Str(&node.method_name)),
            ("packageName", Field::Str(&node.package_name)),
            ("self", Field::Num(i64::from(node.self_samples))),
            ("total", Field::Num(i64::from(node.total_samples))),
            ("callers", Field::Raw(pairs_string(&node.callers))),
            ("callees", Field::Raw(pairs_string(&node.callees))),
        ]
    });
    let allocations = match &results.allocations {
        None => "null".to_string(),
        Some(a) => object(&[
            ("totalBytes", Field::Num(a.total_bytes)),
            ("byClass", Field::Raw(rows_string(&a.by_class))),
            ("bySite", Field::Raw(rows_string(&a.by_site))),
        ]),
    };
    let lock_waits = match &results.lock_waits {
        None => "null".to_string(),
        Some(w) => object(&[(
            "waits",
            Field::Raw(joined(&w.waits, |row| {
                let mut s = String::from("[");
                push_escaped(&mut s, &row.0);
                s.push(',');
                s.push_str(&row.1.to_string());
                s.push(',');
                s.push_str(&row.2.to_string());
                s.push(',');
                s.push_str(&row.3.to_string());
                s.push(']');
                s
            })),
        )]),
    };
    out.push_str(&object(&[
        ("totalSamples", Field::Num(i64::from(results.total_samples))),
        (
            "truncatedSamples",
            Field::Num(i64::from(results.truncated_samples)),
        ),
        (
            "nativeSamples",
            Field::Num(i64::from(results.native_samples)),
        ),
        ("samplePeriodMs", Field::Num(results.sample_period_ms)),
        ("start", Field::Num(results.start_ms)),
        ("end", Field::Num(results.end_ms)),
        ("methods", Field::Raw(methods)),
        ("nativeMethods", Field::Raw(native_methods)),
        ("flame", Field::Raw(flame_object(&results.flame))),
        ("callTree", Field::Raw(tree_object(&results.call_tree))),
        (
            "callersTree",
            Field::Raw(tree_object(&results.callers_tree)),
        ),
        ("methodNodes", Field::Raw(method_nodes)),
        ("allocations", Field::Raw(allocations)),
        ("lockWaits", Field::Raw(lock_waits)),
    ]));
}

fn scenario_error() -> String {
    "JsonSyntaxException: malformed scenario".to_string()
}

/// Port of `scenario` (`base-api/src/main/java/com/tonic/seams/StackAnalyzerSeam.java`).
pub fn scenario(scenario_json: String) -> Result<String, String> {
    let root: serde_json::Value =
        serde_json::from_str(&scenario_json).map_err(|_| scenario_error())?;
    fn as_text(value: &serde_json::Value) -> Result<&str, String> {
        value.as_str().ok_or_else(scenario_error)
    }
    fn as_num(value: &serde_json::Value) -> Result<i64, String> {
        value.as_i64().ok_or_else(scenario_error)
    }
    fn parse_strict_long(
        text_value: &str,
        limit_pos: u128,
        limit_neg: u128,
    ) -> Result<i64, String> {
        let err = || format!("NumberFormatException: For input string: \"{text_value}\"");
        let (negative, digits) = if let Some(rest) = text_value.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = text_value.strip_prefix('+') {
            (false, rest)
        } else {
            (false, text_value)
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        let mut value: u128 = 0;
        for byte in digits.bytes() {
            value = value * 10 + u128::from(byte - b'0');
            if value > if negative { limit_neg } else { limit_pos } {
                return Err(err());
            }
        }
        Ok(if negative {
            (value as i64).wrapping_neg()
        } else {
            value as i64
        })
    }
    fn gson_long(value: &serde_json::Value) -> Result<i64, String> {
        match value {
            serde_json::Value::Number(number) => {
                if let Some(i) = number.as_i64() {
                    Ok(i)
                } else if let Some(u) = number.as_u64() {
                    Ok(u as i64)
                } else if let Some(f) = number.as_f64() {
                    let truncated = f.trunc();
                    if truncated.abs() < 9223372036854775808.0 {
                        Ok(truncated as i64)
                    } else {
                        Ok(truncated.rem_euclid(18446744073709551616.0) as u64 as i64)
                    }
                } else {
                    Err(scenario_error())
                }
            }
            serde_json::Value::String(text_value) => {
                parse_strict_long(text_value, i64::MAX as u128, 1u128 << 63)
            }
            _ => Err(scenario_error()),
        }
    }
    fn gson_int(value: &serde_json::Value) -> Result<i64, String> {
        match value {
            serde_json::Value::String(text_value) => {
                parse_strict_long(text_value, i32::MAX as u128, 1u128 << 31)
            }
            _ => Ok(gson_long(value)? as i32 as i64),
        }
    }
    fn as_flag(value: &serde_json::Value) -> Result<bool, String> {
        value.as_bool().ok_or_else(scenario_error)
    }
    let text = as_text;
    let number = as_num;
    let flag = as_flag;
    let filter_mode = match text(root.get("filterMode").ok_or_else(scenario_error)?)? {
        "PACKAGE" => 1,
        "CLASS" => 2,
        _ => 0,
    };
    let filter = text(root.get("filter").ok_or_else(scenario_error)?)?
        .trim_matches(|c: char| (c as u32) <= 0x20)
        .to_string();
    let pool: Result<Vec<Frame>, String> = root
        .get("framesPool")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(scenario_error)?
        .iter()
        .map(|pair| {
            let pair = pair.as_array().ok_or_else(scenario_error)?;
            if pair.len() != 2 {
                return Err(scenario_error());
            }
            Ok(Frame {
                class_name: text(&pair[0])?.to_string(),
                method_name: text(&pair[1])?.to_string(),
            })
        })
        .collect();
    let pool = pool?;
    let mut events = Vec::new();
    for item in root
        .get("events")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(scenario_error)?
    {
        let kind = number(item.get("k").ok_or_else(scenario_error)?)?;
        let mut frames = Vec::new();
        for index in item
            .get("f")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(scenario_error)?
        {
            let at = usize::try_from(number(index)?).map_err(|_| scenario_error())?;
            frames.push(pool.get(at).ok_or_else(scenario_error)?.clone());
        }
        let event_kind = match kind {
            0 => EventKind::Cpu {
                truncated: item
                    .get("t")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            },
            1 => EventKind::Native,
            2 => EventKind::Alloc {
                object_class: text(item.get("o").ok_or_else(scenario_error)?)?.to_string(),
                bytes: gson_long(item.get("b").ok_or_else(scenario_error)?)?,
            },
            _ => EventKind::LockWait {
                thread: text(item.get("th").ok_or_else(scenario_error)?)?.to_string(),
                lock: text(item.get("l").ok_or_else(scenario_error)?)?.to_string(),
                nanos: gson_long(item.get("n").ok_or_else(scenario_error)?)?,
            },
        };
        events.push(Event {
            kind: event_kind,
            frames,
        });
    }
    let results = analyze(
        filter_mode,
        &filter,
        &events,
        gson_int(root.get("samplePeriodMs").ok_or_else(scenario_error)?)?,
        gson_long(root.get("startMs").ok_or_else(scenario_error)?)?,
        gson_long(root.get("endMs").ok_or_else(scenario_error)?)?,
        flag(root.get("allocationsRecorded").ok_or_else(scenario_error)?)?,
        flag(root.get("locksRecorded").ok_or_else(scenario_error)?)?,
    );
    let mut out = String::new();
    write_results(&mut out, &results);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{Event, EventKind, Frame, analyze};

    fn frame(class: &str, method: &str) -> Frame {
        Frame {
            class_name: class.to_string(),
            method_name: method.to_string(),
        }
    }

    #[test]
    fn hand_cases() {
        let cpu = Event {
            kind: EventKind::Cpu { truncated: true },
            frames: vec![frame("com.example.A", "a"), frame("com.example.B", "b")],
        };
        let nat = Event {
            kind: EventKind::Native,
            frames: vec![frame("com.example.A", "a")],
        };
        let results = analyze(0, "", &[cpu, nat], 10, 0, 100, true, true);
        assert_eq!(results.total_samples, 1);
        assert_eq!(results.truncated_samples, 1);
        assert_eq!(results.methods[0].1, 1);
        assert_eq!(results.method_nodes[0].callers.len(), 1);
    }

    #[test]
    fn scale_200k_events() {
        let frames: Vec<Frame> = (0..40)
            .map(|i| Frame {
                class_name: format!("com.gen.C{i}"),
                method_name: format!("m{i}"),
            })
            .collect();
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        let mut events = Vec::with_capacity(200_000);
        for _ in 0..200_000 {
            let depth = 1 + next() % 4;
            let stack: Vec<Frame> = (0..depth)
                .map(|_| frames[next() % frames.len()].clone())
                .collect();
            events.push(Event {
                kind: EventKind::Cpu { truncated: false },
                frames: stack,
            });
        }
        let results = analyze(0, "", &events, 10, 0, 1_000_000, true, true);
        assert_eq!(results.total_samples, 200_000);
        assert!(!results.methods.is_empty());
    }
}
