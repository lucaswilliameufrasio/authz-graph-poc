//! Separate experiment: immutable DAG (parent IDs precede children), one writer.
use roaring::RoaringBitmap;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Barrier, RwLock},
    time::Instant,
};

#[derive(Clone, Default, PartialEq)]
struct Rules {
    grant: RoaringBitmap,
    ban: RoaringBitmap,
}

struct Topology {
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
}

impl Topology {
    fn new(parents: Vec<Vec<usize>>) -> Self {
        let mut children = vec![vec![]; parents.len()];
        for (child, links) in parents.iter().enumerate() {
            for &parent in links {
                assert!(parent < child, "expected topological IDs");
                children[parent].push(child);
            }
        }
        Self { parents, children }
    }
}

#[derive(Clone)]
struct Snapshot {
    graph: Arc<Topology>,
    direct: Vec<Arc<Rules>>,
    effective: Vec<Arc<Rules>>,
    version: usize,
}

impl Snapshot {
    fn empty(graph: Topology) -> Self {
        let shared_empty = Arc::new(Rules::default());
        let direct = vec![shared_empty; graph.parents.len()];
        Self {
            graph: Arc::new(graph),
            effective: direct.clone(),
            direct,
            version: 0,
        }
    }

    fn allowed(&self, node: usize, cap: u32) -> bool {
        self.effective
            .get(node)
            .is_some_and(|r| r.grant.contains(cap) && !r.ban.contains(cap))
    }

    fn refresh(&mut self, node: usize) -> bool {
        let mut next = self.direct[node].clone();
        for &parent in &self.graph.parents[node] {
            let inherited = &self.effective[parent];
            if next.grant.is_empty() && next.ban.is_empty() {
                next = inherited.clone();
            } else {
                let r = Arc::make_mut(&mut next);
                r.grant |= &inherited.grant;
                r.ban |= &inherited.ban;
            }
        }
        if self.effective[node] == next {
            return false;
        }
        self.effective[node] = next;
        true
    }

    // Start sparse. Switch once if the frontier is wide relative to the suffix.
    fn change(&self, node: usize, rules: Rules) -> (Self, bool) {
        let mut next = self.clone();
        next.version += 1;
        next.direct[node] = Arc::new(rules);
        let mut pending = BTreeSet::from([node]);
        while let Some(id) = pending.pop_first() {
            if pending.len() >= 128 && pending.len() * 16 >= self.direct.len() - id {
                for i in id..self.direct.len() {
                    next.refresh(i);
                }
                return (next, true);
            }
            if next.refresh(id) {
                pending.extend(&self.graph.children[id]);
            }
        }
        (next, false)
    }

    // A shortest witness for the winning effect; None = no applicable rule.
    fn explain(&self, node: usize, cap: u32) -> Option<Vec<usize>> {
        let denied = self.effective.get(node)?.ban.contains(cap);
        let mut queue = VecDeque::from([node]);
        let mut via = vec![usize::MAX; self.direct.len()];
        via[node] = node;
        while let Some(id) = queue.pop_front() {
            let r = &self.direct[id];
            if if denied {
                r.ban.contains(cap)
            } else {
                r.grant.contains(cap)
            } {
                let mut path = vec![id];
                let mut at = id;
                while at != node {
                    at = via[at];
                    path.push(at);
                }
                path.reverse();
                return Some(path);
            }
            for &p in &self.graph.parents[id] {
                if via[p] == usize::MAX {
                    via[p] = id;
                    queue.push_back(p);
                }
            }
        }
        None
    }
}

fn tree(n: usize) -> Snapshot {
    Snapshot::empty(Topology::new(
        (0..n)
            .map(|i| if i == 0 { vec![] } else { vec![(i - 1) / 4] })
            .collect(),
    ))
}

fn million() -> Rules {
    let mut rules = Rules::default();
    rules.grant.insert_range(0..1_000_000);
    rules
}

#[test]
fn explanation_and_isolation() {
    let initial = Snapshot::empty(Topology::new(vec![vec![], vec![0], vec![0], vec![1, 2]]));
    let (old, _) = initial.change(0, million());
    let mut ban = Rules::default();
    ban.ban.insert(999_999);
    let (new, dense) = old.change(2, ban);
    assert!(!dense);
    assert!(old.allowed(3, 999_999));
    assert!(!new.allowed(3, 999_999));
    assert_eq!(new.explain(3, 999_999), Some(vec![3, 2]));
    assert_eq!(new.explain(3, 1), Some(vec![3, 1, 0]));
    assert_eq!(new.explain(3, 1_000_000), None);
    assert!(!new.allowed(4, 1));
    let (restored, _) = new.change(2, Rules::default());
    assert!(restored.allowed(3, 999_999));
}

#[test]
fn dense_frontier_preserves_local_bans() {
    let (base, _) = tree(4096).change(
        1,
        Rules {
            ban: [70000].into_iter().collect(),
            ..Default::default()
        },
    );
    let (next, dense) = base.change(0, million());
    assert!(dense);
    for id in 0..4096 {
        let mut root = id;
        while root > 4 {
            root = (root - 1) / 4;
        }
        assert_eq!(next.allowed(id, 70000), root != 1);
        assert!(next.allowed(id, 999_999));
    }
}

fn main() {
    const N: usize = 100_000;
    const READERS: usize = 8;
    const CAP: u32 = 999_999;
    let (initial, _) = tree(N).change(0, million());
    let shared = RwLock::new(Arc::new(initial));
    let barrier = Barrier::new(READERS + 1);
    let mut writes = Vec::new();
    let mut samples = Vec::new();
    let mut switches = 0;
    let mut total = 0;
    let start = Instant::now();
    std::thread::scope(|scope| {
        let mut workers = vec![];
        for _ in 0..READERS {
            workers.push(scope.spawn(|| {
                let mut timings = Vec::new();
                let mut count = 0;
                barrier.wait();
                loop {
                    let before = Instant::now();
                    let view = shared.read().unwrap().clone();
                    let ok = view.allowed(N - 1 - (count % 10000), CAP);
                    let elapsed = before.elapsed().as_nanos();
                    assert_eq!(ok, view.version % 2 == 1);
                    if count % 32 == 0 {
                        timings.push(elapsed);
                    }
                    count += 1;
                    if view.version == 41 {
                        break;
                    }
                }
                (timings, count)
            }));
        }
        barrier.wait();
        for version in 2..=41 {
            let mut rules = million();
            if version % 2 == 0 {
                rules.ban.insert(CAP);
            }
            let old = shared.read().unwrap().clone();
            let begin = Instant::now();
            let (next, dense) = old.change(0, rules);
            *shared.write().unwrap() = Arc::new(next);
            writes.push(begin.elapsed().as_micros());
            switches += usize::from(dense);
        }
        for worker in workers {
            let (timings, count) = worker.join().unwrap();
            samples.extend(timings);
            total += count;
        }
    });
    let seconds = start.elapsed().as_secs_f64();
    samples.sort_unstable();
    writes.sort_unstable();
    println!(
        "readers={READERS} nodes={N} reads={total} seconds={seconds:.4} reads_per_s={:.0} sampled_p99_ns={} dense_switches={switches} write_median_us={} write_max_us={}",
        total as f64 / seconds,
        samples[samples.len() * 99 / 100],
        writes[20],
        writes[39]
    );
    println!(
        "allow path: {:?}",
        shared.read().unwrap().explain(N - 1, CAP)
    );
}
