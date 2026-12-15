use authz_graph_poc::{Graph, Rules, Walker};
use std::{hint::black_box, time::Instant};

const READ: Rules = Rules { allow: 1, deny: 0 };
const BAN: Rules = Rules { allow: 0, deny: 1 };
const EMPTY: Rules = Rules { allow: 0, deny: 0 };

#[cfg(all(test, feature = "cedar-policy"))]
#[test]
fn native_cedar_parity() {
    use cedar_policy::{
        Authorizer, Context, Decision, Entities, Entity, EntityUid, PolicySet, Request,
    };
    let uid = |i: usize| format!("Group::\"{i}\"").parse::<EntityUid>().unwrap();
    let parents: Vec<Vec<usize>> = (0..64)
        .map(|i| (0..i).filter(|p| (i * 13 + p * 7) % 17 < 2).collect())
        .collect();
    let entities = Entities::from_entities(
        parents.iter().enumerate().map(|(i, links)| {
            Entity::new_no_attrs(uid(i), links.iter().copied().map(uid).collect())
        }),
        None,
    )
    .unwrap();
    let mut g = Graph::new(parents, vec![EMPTY; 64]).unwrap();
    let auth = Authorizer::new();
    for blocked in 1..=16 {
        g.replace(0, READ).unwrap();
        g.replace(blocked, BAN).unwrap();
        let policies:PolicySet=format!("permit(principal in Group::\"0\",action,resource); forbid(principal in Group::\"{blocked}\",action,resource);").parse().unwrap();
        for id in 0..64 {
            let req = Request::new(
                uid(id),
                r#"Action::"read""#.parse().unwrap(),
                r#"Tool::"logs""#.parse().unwrap(),
                Context::empty(),
                None,
            )
            .unwrap();
            let response = auth.is_authorized(&req, &policies, &entities);
            assert_eq!(response.diagnostics().errors().count(), 0);
            assert_eq!(
                response.decision() == Decision::Allow,
                g.permissions(id) == 1,
                "node {id}, ban {blocked}"
            );
        }
        g.replace_dense(blocked, EMPTY).unwrap();
    }
}

// p95 of batch means in ns/op, not a request latency percentile.
fn measure(batch: usize, mut f: impl FnMut(usize) -> u64) -> f64 {
    let mut samples = Vec::new();
    for round in 0..33 {
        let start = Instant::now();
        for i in 0..batch {
            black_box(f(black_box(round * batch + i)));
        }
        if round >= 2 {
            samples.push(start.elapsed().as_nanos() as f64 / batch as f64);
        }
    }
    samples.sort_by(f64::total_cmp);
    samples[29]
}

fn scenario(shape: &str, n: usize) {
    let start = Instant::now();
    let parents = (0..n)
        .map(|i| {
            if i == 0 {
                return vec![];
            }
            match shape {
                "chain" => vec![i - 1],
                "tree" => vec![(i - 1) / 4],
                "fan" if i == n - 1 => (1..i).collect(),
                "fan" => vec![0],
                "diamond" if i % 3 == 0 => vec![i - 2, i - 1],
                "diamond" => vec![((i - 1) / 3) * 3],
                _ => unreachable!(),
            }
        })
        .collect();
    let mut rules = vec![EMPTY; n];
    rules[0] = READ;
    let mut g = Graph::new(parents, rules).unwrap();
    let build = start.elapsed().as_secs_f64() * 1e3;
    let mut w = Walker::new(n);
    let target = |i: usize| {
        if shape == "tree" {
            n - 1 - (i * 7919 % (n / 2))
        } else {
            n - 1
        }
    };
    let verify = |g: &Graph, w: &mut Walker, expected: u64| {
        assert_eq!(g.permissions(n - 1), expected);
        for i in 0..8 {
            let id = target(i);
            assert_eq!(g.permissions(id), w.permissions(g, id));
        }
    };
    verify(&g, &mut w, 1);
    let batch = if shape == "tree" {
        512
    } else {
        (50000 / n).clamp(1, 512)
    };
    let walk = measure(batch, |i| w.permissions(&g, target(i)));
    let cached = measure(4096, |i| black_box(&g).permissions(target(i)));
    let mut times = Vec::new();
    let mut dense = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let changed = g.replace(0, BAN).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(changed, n);
        verify(&g, &mut w, 0);
        g.replace(0, READ).unwrap();
        verify(&g, &mut w, 1);
        let t = Instant::now();
        let changed = g.replace_dense(0, BAN).unwrap();
        dense.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(changed, n);
        verify(&g, &mut w, 0);
        g.replace_dense(0, READ).unwrap();
        verify(&g, &mut w, 1);
    }
    times.sort_by(f64::total_cmp);
    dense.sort_by(f64::total_cmp);
    g.set_global(BAN);
    verify(&g, &mut w, 0);
    let overlay = measure(4096, |i| {
        g.set_global(black_box(if i % 2 == 0 { BAN } else { EMPTY }));
        black_box(&g).permissions(target(i))
    });
    verify(&g, &mut w, 1);
    println!(
        "{shape},{n},{build:.3},{walk:.2},{cached:.2},{:.6},{overlay:.2},{:.6}",
        times[2], dense[2]
    );
}

fn move_subtree() {
    let n = 100_002;
    let mut g = Graph::new(
        (0..n)
            .map(|i| match i {
                0 | 1 => vec![],
                2 => vec![0],
                _ => vec![i - 1],
            })
            .collect(),
        vec![EMPTY; n],
    )
    .unwrap();
    g.replace(0, READ).unwrap();
    g.replace(1, BAN).unwrap();
    let mut w = Walker::new(n);
    assert_eq!(g.permissions(n - 1), 1);
    let start = Instant::now();
    g.reparent(2, vec![1]).unwrap();
    eprintln!(
        "move 100000 nodes: {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    assert_eq!(w.permissions(&g, n - 1), 0);
    assert_eq!(g.permissions(n - 1), 0);
}

#[cfg(feature = "cedar-policy")]
fn cedar() {
    use cedar_policy::{
        Authorizer, Context, Decision, Entities, Entity, EntityUid, PolicySet, Request,
    };
    let policies: PolicySet = r#"permit(principal in Group::"0",action == Action::"read",resource);
    forbid(principal in Group::"blocked",action,resource);"#
        .parse()
        .unwrap();
    let auth = Authorizer::new();
    let group = |i: usize| format!("Group::\"{i}\"").parse::<EntityUid>().unwrap();
    for depth in [1, 10, 100, 300, 1000] {
        let request = Request::new(
            group(depth),
            r#"Action::"read""#.parse().unwrap(),
            r#"Tool::"logs""#.parse().unwrap(),
            Context::empty(),
            None,
        )
        .unwrap();
        let t = Instant::now();
        let entities = Entities::from_entities(
            (1..=depth).map(|i| Entity::new_no_attrs(group(i), [group(i - 1)].into())),
            None,
        )
        .unwrap();
        let prep = t.elapsed().as_secs_f64() * 1e3;
        let decide = || {
            auth.is_authorized(&request, &policies, &entities)
                .decision()
                == Decision::Allow
        };
        assert!(decide());
        let cost = measure(64, |_| u64::from(decide()));
        eprintln!("cedar depth={depth} prepare_ms={prep:.3} ready_ns={cost:.2}");
    }
}

fn main() {
    let large = std::env::args().any(|a| a == "--large");
    println!(
        "shape,n,build_ms,walk_ns,index_ns,root_change_ms,global_change_and_read_ns,dense_change_ms"
    );
    for n in [1, 10, 100, 1000, 10000, 100000] {
        scenario("chain", n);
    }
    scenario("diamond", 100_000);
    scenario("fan", 100_002);
    scenario("tree", 1_000_000);
    if large {
        scenario("tree", 10_000_000);
    }
    move_subtree();
    #[cfg(feature = "cedar-policy")]
    cedar();
}
