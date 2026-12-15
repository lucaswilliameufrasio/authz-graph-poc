use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Bit i identifies the same capability throughout a graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    pub allow: u64,
    pub deny: u64,
}

impl Rules {
    fn merge(self, other: Self) -> Self {
        Self {
            allow: self.allow | other.allow,
            deny: self.deny | other.deny,
        }
    }

    fn permissions(self) -> u64 {
        self.allow & !self.deny
    }
}

pub struct Graph {
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
    rank: Vec<usize>,
    order: Vec<usize>,
    queued: Vec<bool>,
    local: Vec<Rules>,
    inherited: Vec<Rules>,
    global: Rules,
}

impl Graph {
    pub fn new(parents: Vec<Vec<usize>>, local: Vec<Rules>) -> Result<Self, &'static str> {
        let n = parents.len();
        if local.len() != n {
            return Err("missing rules");
        }
        let mut children = vec![vec![]; n];
        let mut degrees = Vec::with_capacity(n);
        let mut order = Vec::with_capacity(n);
        for (id, links) in parents.iter().enumerate() {
            degrees.push(links.len());
            if links.is_empty() {
                order.push(id);
            }
            for &parent in links {
                children.get_mut(parent).ok_or("unknown parent")?.push(id);
            }
        }
        let mut rank = vec![0; n];
        let mut inherited = local.clone();
        for i in 0..n {
            let id = *order.get(i).ok_or("cycle")?;
            rank[id] = i;
            for &child in &children[id] {
                inherited[child] = inherited[child].merge(inherited[id]);
                degrees[child] -= 1;
                if degrees[child] == 0 {
                    order.push(child);
                }
            }
        }
        Ok(Self {
            parents,
            children,
            rank,
            order,
            queued: vec![false; n],
            local,
            inherited,
            global: Rules::default(),
        })
    }

    pub fn permissions(&self, id: usize) -> u64 {
        self.inherited
            .get(id)
            .map_or(0, |r| r.merge(self.global).permissions())
    }

    /// Applies to every known node, including disconnected components.
    pub fn set_global(&mut self, rules: Rules) {
        self.global = rules;
    }

    fn refresh(&mut self, node: usize) -> bool {
        let mut next = self.local[node];
        for &p in &self.parents[node] {
            next = next.merge(self.inherited[p]);
        }
        if next == self.inherited[node] {
            return false;
        }
        self.inherited[node] = next;
        true
    }

    /// Linear pass over a topological suffix for high fan-out updates.
    pub fn replace_dense(&mut self, id: usize, rules: Rules) -> Result<usize, &'static str> {
        *self.local.get_mut(id).ok_or("unknown node")? = rules;
        let mut changed = 0;
        for i in self.rank[id]..self.order.len() {
            changed += usize::from(self.refresh(self.order[i]));
        }
        Ok(changed)
    }

    /// Exclusive update. A diamond is recomputed only after all changed parents.
    pub fn replace(&mut self, id: usize, rules: Rules) -> Result<usize, &'static str> {
        *self.local.get_mut(id).ok_or("unknown node")? = rules;
        let mut work = BinaryHeap::from([Reverse((self.rank[id], id))]);
        let mut changed = 0;
        while let Some(Reverse((_, node))) = work.pop() {
            self.queued[node] = false;
            if !self.refresh(node) {
                continue;
            }
            changed += 1;
            for &child in &self.children[node] {
                if !self.queued[child] {
                    self.queued[child] = true;
                    work.push(Reverse((self.rank[child], child)));
                }
            }
        }
        Ok(changed)
    }

    /// Validate and build the replacement before publishing it.
    pub fn reparent(&mut self, id: usize, links: Vec<usize>) -> Result<(), &'static str> {
        let mut parents = self.parents.clone();
        *parents.get_mut(id).ok_or("unknown node")? = links;
        let mut next = Self::new(parents, self.local.clone())?;
        next.global = self.global;
        *self = next;
        Ok(())
    }
}

/// Independent traversal of direct grants and bans; reuse scratch space across queries.
pub struct Walker {
    visited: Vec<bool>,
    nodes: Vec<usize>,
}

impl Walker {
    pub fn new(n: usize) -> Self {
        Self {
            visited: vec![false; n],
            nodes: vec![],
        }
    }
    pub fn permissions(&mut self, graph: &Graph, id: usize) -> u64 {
        if id >= graph.local.len() {
            return 0;
        }
        self.visited.resize(graph.local.len(), false);
        self.nodes.push(id);
        self.visited[id] = true;
        let mut allow = graph.global.allow;
        let mut deny = graph.global.deny;
        let mut pos = 0;
        while pos < self.nodes.len() {
            let node = self.nodes[pos];
            pos += 1;
            allow |= graph.local[node].allow;
            deny |= graph.local[node].deny;
            for &p in &graph.parents[node] {
                if !self.visited[p] {
                    self.visited[p] = true;
                    self.nodes.push(p);
                }
            }
        }
        for i in self.nodes.drain(..) {
            self.visited[i] = false;
        }
        allow & !deny
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alternate_paths_revocation_and_cycle() {
        let mut g = Graph::new(
            vec![vec![1, 2], vec![3], vec![3], vec![]],
            vec![Rules::default(); 4],
        )
        .unwrap();
        let read = Rules { allow: 1, deny: 0 };
        let ban = Rules { allow: 0, deny: 1 };
        assert_eq!(g.replace(3, read), Ok(4));
        g.replace(2, read).unwrap();
        g.replace(3, Rules::default()).unwrap();
        assert_eq!(g.permissions(0), 1);
        g.replace(1, ban).unwrap();
        assert_eq!(g.permissions(0), 0);
        assert_eq!(g.reparent(3, vec![0]), Err("cycle"));
        assert_eq!(g.reparent(0, vec![9]), Err("unknown parent"));
        assert_eq!(g.permissions(0), 0);
        g.reparent(0, vec![2]).unwrap();
        assert_eq!(g.permissions(0), 1);
        g.set_global(ban);
        assert_eq!(g.permissions(0), 0);
        g.set_global(read);
        assert_eq!(g.permissions(1), 0);
        assert_eq!(g.permissions(9), 0);
    }

    #[test]
    fn differential_mutations() {
        let mut seed = 42u64;
        let mut rng = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let n = 128;
        let mut g = Graph::new(
            (0..n)
                .map(|i| (0..i).filter(|_| rng() % 20 == 0).collect())
                .collect(),
            vec![Rules::default(); n],
        )
        .unwrap();
        let mut w = Walker::new(n);
        for step in 0..1000 {
            let id = rng() as usize % n;
            let r = Rules {
                allow: rng() & rng() & rng(),
                deny: rng() & rng() & rng() & rng(),
            };
            match step % 20 {
                0 => g.set_global(r),
                2..=10 => {
                    g.replace_dense(id, r).unwrap();
                }
                1 => g
                    .reparent(id, (0..id).filter(|_| rng() % 17 == 0).collect())
                    .unwrap(),
                _ => {
                    g.replace(id, r).unwrap();
                }
            }
            for i in 0..n {
                assert_eq!(
                    g.permissions(i),
                    w.permissions(&g, i),
                    "step={step}, id={i}"
                );
            }
        }
    }
}
