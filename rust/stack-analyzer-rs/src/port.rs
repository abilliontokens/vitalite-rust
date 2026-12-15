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

/// Per-method counts (`MethodStats` self/total).
#[derive(Debug, Clone)]
pub struct MethodCount {
    pub key: String,
    pub self_samples: i32,
    pub total_samples: i32,
}

/// A call-tree node (`CallTreeNode`): totals plus caller/callee counts for method nodes.
#[derive(Debug, Clone)]
pub struct TreeNode {
    pub method: String,
    pub class_name: String,
    pub package: String,
    pub total: i32,
    pub self_samples: i32,
    pub children: Vec<TreeNode>,
    index: HashMap<String, usize>,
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
            index: HashMap::new(),
        }
    }

    fn child(&mut self, key: &str, frame: &Frame) -> &mut TreeNode {
        let at = *self.index.entry(key.to_string()).or_insert_with(|| {
            self.children.push(TreeNode {
                method: frame.method_name.clone(),
                class_name: frame.class_name.clone(),
                package: frame.package_name().to_string(),
                total: 0,
                self_samples: 0,
                children: Vec::new(),
                index: HashMap::new(),
            });
            self.children.len() - 1
        });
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
}

fn includes(filter_mode: i32, filter: &str, class_name: &str) -> bool {
    match filter_mode {
        1 => filter.is_empty() || class_name.starts_with(filter),
        2 => filter.is_empty() || class_name == filter,
        _ => true,
    }
}

fn add_pair(pairs: &mut Vec<(String, i32)>, key: &str) {
    match pairs.iter_mut().find(|(existing, _)| existing == key) {
        Some((_, count)) => *count = count.wrapping_add(1),
        None => pairs.push((key.to_string(), 1)),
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
    let mut stats: Vec<MethodCount> = Vec::new();
    let mut stats_at: HashMap<String, usize> = HashMap::new();
    let mut native_stats: Vec<MethodCount> = Vec::new();
    let mut native_at: HashMap<String, usize> = HashMap::new();
    let mut nodes: Vec<MethodNode> = Vec::new();
    let mut nodes_at: HashMap<String, usize> = HashMap::new();
    let mut flame = FlameNode::root();
    let mut call_tree = TreeNode::root();
    let mut callers_tree = TreeNode::root();
    let mut samples: i32 = 0;
    let mut truncated_samples: i32 = 0;
    let mut native_samples: i32 = 0;
    let mut allocated_bytes: i64 = 0;
    let mut by_class: Vec<(String, i64, i64)> = Vec::new();
    let mut by_site: Vec<(String, i64, i64)> = Vec::new();
    let mut waits: Vec<(String, i64, i64, i64)> = Vec::new();

    let stat_at =
        |list: &mut Vec<MethodCount>, at: &mut HashMap<String, usize>, key: &str| -> usize {
            *at.entry(key.to_string()).or_insert_with(|| {
                list.push(MethodCount {
                    key: key.to_string(),
                    self_samples: 0,
                    total_samples: 0,
                });
                list.len() - 1
            })
        };
    let total_at = |list: &mut Vec<(String, i64, i64)>, key: &str, bytes: i64| match list
        .iter_mut()
        .find(|(existing, _, _)| existing == key)
    {
        Some((_, sum, count)) => {
            *sum = sum.wrapping_add(bytes);
            *count = count.wrapping_add(1);
        }
        None => list.push((key.to_string(), bytes, 1)),
    };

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
                    let at = stat_at(&mut stats, &mut stats_at, &key);
                    let node_at = *nodes_at.entry(key.clone()).or_insert_with(|| {
                        nodes.push(MethodNode {
                            key: key.clone(),
                            class_name: frame.class_name.clone(),
                            method_name: frame.method_name.clone(),
                            package_name: frame.package_name().to_string(),
                            self_samples: 0,
                            total_samples: 0,
                            callers: Vec::new(),
                            callees: Vec::new(),
                        });
                        nodes.len() - 1
                    });
                    if index == 0 {
                        stats[at].self_samples = stats[at].self_samples.wrapping_add(1);
                        nodes[node_at].self_samples = nodes[node_at].self_samples.wrapping_add(1);
                    }
                    if counted.insert(key) {
                        stats[at].total_samples = stats[at].total_samples.wrapping_add(1);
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
                            let callee_at = nodes_at[&callee_key];
                            add_pair(&mut nodes[callee_at].callers, &caller_key);
                            let caller_at = nodes_at[&caller_key];
                            add_pair(&mut nodes[caller_at].callees, &callee_key);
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
                    let at = stat_at(&mut native_stats, &mut native_at, &key);
                    if index == 0 {
                        native_stats[at].self_samples =
                            native_stats[at].self_samples.wrapping_add(1);
                    }
                    if counted.insert(key) {
                        native_stats[at].total_samples =
                            native_stats[at].total_samples.wrapping_add(1);
                    }
                }
            }
            EventKind::Alloc {
                object_class,
                bytes,
            } => {
                allocated_bytes = allocated_bytes.wrapping_add(*bytes);
                total_at(&mut by_class, object_class, *bytes);
                let site = frames
                    .iter()
                    .find(|frame| includes(filter_mode, filter, &frame.class_name))
                    .map_or_else(|| "(outside the filter)".to_string(), Frame::key);
                total_at(&mut by_site, &site, *bytes);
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
                match waits
                    .iter_mut()
                    .find(|(existing, _, _, _)| *existing == wkey)
                {
                    Some((_, sum, count, max)) => {
                        *sum = sum.wrapping_add(*nanos);
                        *count = count.wrapping_add(1);
                        if *nanos > *max {
                            *max = *nanos;
                        }
                    }
                    None => waits.push((wkey, *nanos, 1, (*nanos).max(0))),
                }
            }
        }
    }

    stats.sort_by_key(|m| {
        (
            Reverse(m.self_samples),
            m.key.encode_utf16().collect::<Vec<u16>>(),
        )
    });
    native_stats.sort_by_key(|m| {
        (
            Reverse(m.self_samples),
            m.key.encode_utf16().collect::<Vec<u16>>(),
        )
    });
    for node in &mut nodes {
        node.callers
            .sort_by_key(|(k, c)| (Reverse(*c), k.encode_utf16().collect::<Vec<u16>>()));
        node.callees
            .sort_by_key(|(k, c)| (Reverse(*c), k.encode_utf16().collect::<Vec<u16>>()));
    }
    nodes.sort_by_key(|n| n.key.encode_utf16().collect::<Vec<u16>>());
    by_class.sort_by_key(|(k, v, _)| (Reverse(*v), k.encode_utf16().collect::<Vec<u16>>()));
    by_site.sort_by_key(|(k, v, _)| (Reverse(*v), k.encode_utf16().collect::<Vec<u16>>()));
    waits.sort_by_key(|(k, t, _, _)| (Reverse(*t), k.encode_utf16().collect::<Vec<u16>>()));
    fn sort_tree(node: &mut TreeNode) {
        node.children.sort_by_key(|c| {
            format!("{}.{}", c.class_name, c.method)
                .encode_utf16()
                .collect::<Vec<u16>>()
        });
        for child in &mut node.children {
            sort_tree(child);
        }
    }
    sort_tree(&mut call_tree);
    sort_tree(&mut callers_tree);

    Results {
        total_samples: samples,
        truncated_samples,
        native_samples,
        sample_period_ms,
        start_ms,
        end_ms,
        methods: stats,
        native_methods: native_stats,
        flame,
        call_tree,
        callers_tree,
        method_nodes: nodes,
        allocations: allocations_recorded.then_some(Allocations {
            total_bytes: allocated_bytes,
            by_class,
            by_site,
        }),
        lock_waits: locks_recorded.then_some(LockWaits { waits }),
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

fn str_field(out: &mut String, first: &mut bool, key: &str, value: &str) {
    if !*first {
        out.push(',');
    }
    *first = false;
    push_escaped(out, key);
    out.push(':');
    push_escaped(out, value);
}

fn num_field(out: &mut String, first: &mut bool, key: &str, value: i64) {
    if !*first {
        out.push(',');
    }
    *first = false;
    push_escaped(out, key);
    out.push(':');
    out.push_str(&value.to_string());
}

fn flame_json(out: &mut String, node: &FlameNode) {
    let mut first = true;
    out.push('{');
    str_field(out, &mut first, "method", &node.method);
    str_field(out, &mut first, "className", &node.class_name);
    str_field(out, &mut first, "package", &node.package);
    num_field(out, &mut first, "samples", node.samples);
    out.push_str(",\"children\":[");
    for (index, child) in node.children.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        flame_json(out, child);
    }
    out.push_str("]}");
}

fn tree_json(out: &mut String, node: &TreeNode) {
    let mut first = true;
    out.push('{');
    str_field(out, &mut first, "method", &node.method);
    str_field(out, &mut first, "className", &node.class_name);
    str_field(out, &mut first, "package", &node.package);
    num_field(out, &mut first, "total", i64::from(node.total));
    num_field(out, &mut first, "self", i64::from(node.self_samples));
    out.push_str(",\"children\":[");
    for (index, child) in node.children.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        tree_json(out, child);
    }
    out.push_str("]}");
}

fn pairs_json(out: &mut String, pairs: &[(String, i32)]) {
    out.push('[');
    for (index, (key, count)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('[');
        push_escaped(out, key);
        out.push(',');
        out.push_str(&count.to_string());
        out.push(']');
    }
    out.push(']');
}

fn rows3_json(out: &mut String, rows: &[(String, i64, i64)]) {
    out.push('[');
    for (index, (key, first, second)) in rows.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('[');
        push_escaped(out, key);
        out.push(',');
        out.push_str(&first.to_string());
        out.push(',');
        out.push_str(&second.to_string());
        out.push(']');
    }
    out.push(']');
}

fn write_results(out: &mut String, results: &Results) {
    let mut first = true;
    out.push('{');
    num_field(
        out,
        &mut first,
        "totalSamples",
        i64::from(results.total_samples),
    );
    num_field(
        out,
        &mut first,
        "truncatedSamples",
        i64::from(results.truncated_samples),
    );
    num_field(
        out,
        &mut first,
        "nativeSamples",
        i64::from(results.native_samples),
    );
    num_field(out, &mut first, "samplePeriodMs", results.sample_period_ms);
    num_field(out, &mut first, "start", results.start_ms);
    num_field(out, &mut first, "end", results.end_ms);
    for (key, list) in [
        ("methods", &results.methods),
        ("nativeMethods", &results.native_methods),
    ] {
        if !first {
            out.push(',');
        }
        first = false;
        push_escaped(out, key);
        out.push_str(":[");
        for (index, method) in list.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let mut inner = true;
            out.push('{');
            str_field(out, &mut inner, "key", &method.key);
            num_field(out, &mut inner, "self", i64::from(method.self_samples));
            num_field(out, &mut inner, "total", i64::from(method.total_samples));
            out.push('}');
        }
        out.push(']');
    }
    if !first {
        out.push(',');
    }
    push_escaped(out, "flame");
    out.push(':');
    flame_json(out, &results.flame);
    out.push(',');
    push_escaped(out, "callTree");
    out.push(':');
    tree_json(out, &results.call_tree);
    out.push(',');
    push_escaped(out, "callersTree");
    out.push(':');
    tree_json(out, &results.callers_tree);
    out.push(',');
    push_escaped(out, "methodNodes");
    out.push_str(":[");
    for (index, node) in results.method_nodes.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let mut inner = true;
        out.push('{');
        str_field(out, &mut inner, "key", &node.key);
        str_field(out, &mut inner, "className", &node.class_name);
        str_field(out, &mut inner, "methodName", &node.method_name);
        str_field(out, &mut inner, "packageName", &node.package_name);
        num_field(out, &mut inner, "self", i64::from(node.self_samples));
        num_field(out, &mut inner, "total", i64::from(node.total_samples));
        out.push(',');
        push_escaped(out, "callers");
        out.push(':');
        pairs_json(out, &node.callers);
        out.push(',');
        push_escaped(out, "callees");
        out.push(':');
        pairs_json(out, &node.callees);
        out.push('}');
    }
    out.push_str("],\"allocations\":");
    match &results.allocations {
        None => out.push_str("null"),
        Some(allocations) => {
            let mut inner = true;
            out.push('{');
            num_field(out, &mut inner, "totalBytes", allocations.total_bytes);
            out.push(',');
            push_escaped(out, "byClass");
            out.push(':');
            rows3_json(out, &allocations.by_class);
            out.push(',');
            push_escaped(out, "bySite");
            out.push(':');
            rows3_json(out, &allocations.by_site);
            out.push('}');
        }
    }
    out.push_str(",\"lockWaits\":");
    match &results.lock_waits {
        None => out.push_str("null"),
        Some(lock_waits) => {
            out.push_str("{\"waits\":[");
            for (index, (key, total, count, max)) in lock_waits.waits.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('[');
                push_escaped(out, key);
                out.push(',');
                out.push_str(&total.to_string());
                out.push(',');
                out.push_str(&count.to_string());
                out.push(',');
                out.push_str(&max.to_string());
                out.push(']');
            }
            out.push_str("]}");
        }
    }
    out.push('}');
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
    let filter = text(root.get("filter").ok_or_else(scenario_error)?)?.to_string();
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
                bytes: number(item.get("b").ok_or_else(scenario_error)?)?,
            },
            _ => EventKind::LockWait {
                thread: text(item.get("th").ok_or_else(scenario_error)?)?.to_string(),
                lock: text(item.get("l").ok_or_else(scenario_error)?)?.to_string(),
                nanos: number(item.get("n").ok_or_else(scenario_error)?)?,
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
        number(root.get("samplePeriodMs").ok_or_else(scenario_error)?)?,
        number(root.get("startMs").ok_or_else(scenario_error)?)?,
        number(root.get("endMs").ok_or_else(scenario_error)?)?,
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
        let events = vec![
            Event {
                kind: EventKind::Cpu { truncated: true },
                frames: vec![frame("com.example.A", "a"), frame("com.example.B", "b")],
            },
            Event {
                kind: EventKind::Native,
                frames: vec![frame("com.example.A", "a")],
            },
        ];
        let results = analyze(0, "", &events, 10, 0, 100, true, true);
        assert_eq!(results.total_samples, 1);
        assert_eq!(results.truncated_samples, 1);
        assert_eq!(results.methods[0].self_samples, 1);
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
