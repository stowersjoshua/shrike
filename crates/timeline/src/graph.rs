//! The links of a plan as a graph over task positions.

/// Lists of numbers, one list per node, stored in one piece.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    /// Keeps the order in which `pairs` names the items of a node.
    pub fn new(nodes: usize, pairs: impl Iterator<Item = (u32, u32)> + Clone) -> Self {
        let mut start = vec![0u32; nodes + 1];
        for (node, _) in pairs.clone() {
            start[node as usize + 1] += 1;
        }
        for i in 0..nodes {
            start[i + 1] += start[i];
        }
        let mut next = start.clone();
        let mut items = vec![0; start[nodes] as usize];
        for (node, item) in pairs {
            let slot = &mut next[node as usize];
            items[*slot as usize] = item;
            *slot += 1;
        }
        Self { start, items }
    }

    pub fn of(&self, node: u32) -> &[u32] {
        let node = node as usize;
        &self.items[self.start[node] as usize..self.start[node + 1] as usize]
    }
}

/// Links by position. A link with an end outside the plan, or from a task to itself, has no ends.
#[derive(Clone, Debug, Default)]
pub(crate) struct Graph {
    pub ends: Vec<Option<(u32, u32)>>,
    /// Links that leave a task as predecessor.
    pub outgoing: Lists,
    /// Links that arrive at a task as successor.
    pub incoming: Lists,
}

impl Graph {
    pub fn new(tasks: usize, ends: Vec<Option<(u32, u32)>>) -> Self {
        let pairs = ends.iter().enumerate().filter_map(|(i, e)| e.map(|(p, s)| (i as u32, p, s)));
        let outgoing = Lists::new(tasks, pairs.clone().map(|(link, p, _)| (p, link)));
        let incoming = Lists::new(tasks, pairs.map(|(link, _, s)| (s, link)));
        Self { ends, outgoing, incoming }
    }

    /// The links that leave `task`, each with its successor.
    pub fn successors(&self, task: u32) -> impl Iterator<Item = (u32, u32)> {
        let links = self.outgoing.of(task).iter();
        links.filter_map(|&link| self.ends[link as usize].map(|(_, s)| (link, s)))
    }

    /// The links that arrive at `task`, each with its predecessor.
    pub fn predecessors(&self, task: u32) -> impl Iterator<Item = (u32, u32)> {
        let links = self.incoming.of(task).iter();
        links.filter_map(|&link| self.ends[link as usize].map(|(p, _)| (link, p)))
    }

    /// Groups tasks that wait for each other in a circle, following only links between kept tasks.
    pub fn components(&self, keep: impl Fn(u32) -> bool) -> Components {
        const NEW: u32 = u32::MAX;
        let nodes = self.outgoing.start.len().saturating_sub(1);
        let mut found = vec![NEW; nodes];
        let mut low = vec![0u32; nodes];
        let mut group = vec![NEW; nodes];
        let mut order = Vec::new();
        let (mut counter, mut groups) = (0, 0);
        let mut open: Vec<u32> = Vec::new();
        // Tarjan's algorithm with an explicit stack, because a chain can be thousands of tasks long.
        let mut walk: Vec<(u32, usize)> = Vec::new();
        for root in 0..nodes as u32 {
            if found[root as usize] != NEW || !keep(root) {
                continue;
            }
            walk.push((root, 0));
            while let Some(&mut (node, ref mut step)) = walk.last_mut() {
                let n = node as usize;
                if *step == 0 {
                    found[n] = counter;
                    low[n] = counter;
                    counter += 1;
                    open.push(node);
                }
                let link = self.outgoing.of(node).get(*step).copied();
                *step += 1;
                if let Some(link) = link {
                    let Some((_, next)) = self.ends[link as usize] else { continue };
                    if !keep(next) {
                        continue;
                    }
                    if found[next as usize] == NEW {
                        walk.push((next, 0));
                    } else if group[next as usize] == NEW {
                        low[n] = low[n].min(found[next as usize]);
                    }
                    continue;
                }
                walk.pop();
                if let Some(&(parent, _)) = walk.last() {
                    low[parent as usize] = low[parent as usize].min(low[n]);
                }
                if low[n] == found[n] {
                    while let Some(member) = open.pop() {
                        group[member as usize] = groups;
                        order.push(member);
                        if member == node {
                            break;
                        }
                    }
                    groups += 1;
                }
            }
        }
        Components { group, order }
    }
}

pub(crate) struct Components {
    /// Same number: the tasks wait for each other in a circle.
    pub group: Vec<u32>,
    /// Kept tasks, every successor before its predecessors (within a circle in any order).
    pub order: Vec<u32>,
}
