//! Model Yrs client scheduling and forward conflict walks for nested XML fragments.
mod decode;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::collections::HashMap;
use std::ops::Range;
use yrs::block::{ClientID, ID};

/// Return whether one nested XML fragment reaches the modeled conflict-visit limit
/// when cold-loading a complete V1 snapshot. Runs without applying the update.
/// Named roots have no encoded type and are excluded. ValueError indicates
/// invalid input, unsupported dependencies or block boundaries, or exhausted
/// inspection work budget. A false result only describes this conflict pattern.
#[pyfunction]
#[pyo3(signature = (update, *, limit=200_000, max_work=1_000_000))]
pub fn has_fragment_conflict(
    py: Python<'_>,
    update: &[u8],
    limit: usize,
    max_work: usize,
) -> PyResult<bool> {
    if limit == 0 {
        return Err(PyValueError::new_err("limit must be positive"));
    }
    py.detach(|| {
        let (blocks, remaining) = decode::blocks(update, max_work)?;
        exceeds_limit(&blocks, limit, remaining)
    })
}

struct UpdateBlock {
    id: ID,
    length: u32,
    origin: Option<ID>,
    right_origin: Option<ID>,
    parent_id: Option<ID>,
    kind: BlockKind,
}

#[derive(PartialEq, Eq)]
enum BlockKind {
    Item,
    XmlFragment,
    Skip,
}

impl UpdateBlock {
    /// The first referenced client that must advance before this item can be visited.
    fn missing_dependency(
        &self,
        clients: &HashMap<ClientID, Client>,
    ) -> PyResult<Option<ClientID>> {
        for id in [self.origin, self.right_origin, self.parent_id].into_iter().flatten() {
            let Some(cursor) = clients.get(&id.client) else {
                return Err(unresolved_dependency());
            };
            if id.clock < cursor.clock {
                continue;
            }
            if id.client == self.id.client || cursor.waiting || cursor.next == cursor.blocks.end {
                return Err(unresolved_dependency());
            }
            return Ok(Some(id.client));
        }
        Ok(None)
    }

    fn last_id(&self) -> ID {
        // locate() only selects nonempty blocks; decoding checked the end clock.
        ID::new(self.id.client, self.id.clock + self.length - 1)
    }
}

fn unresolved_dependency() -> PyErr {
    PyValueError::new_err("Fragment analysis requires resolvable snapshot dependencies")
}

struct Client {
    blocks: Range<usize>,
    next: usize,
    clock: u32,
    waiting: bool,
}

impl Client {
    fn locate(&self, blocks: &[UpdateBlock], clock: u32) -> Option<usize> {
        let group = &blocks[self.blocks.clone()];
        let offset = group.partition_point(|b| b.id.clock <= clock).checked_sub(1)?;
        let block = &group[offset];
        (clock - block.id.clock < block.length).then_some(self.blocks.start + offset)
    }
}

#[derive(Clone, Default)]
struct Links {
    owner: Option<usize>,
    next: Option<usize>,
    // Left neighbor named by the encoded origin, before conflict resolution.
    origin: Option<usize>,
    last_visit: usize,
}

#[derive(Default)]
struct Fragment {
    head: Option<usize>,
    visits: usize,
}

struct Model<'a> {
    blocks: &'a [UpdateBlock],
    links: Vec<Links>,
    fragments: HashMap<usize, Fragment>,
    total_visits: usize,
    visit_budget: usize,
}

impl Model<'_> {
    fn visit(
        &mut self,
        index: usize,
        clients: &HashMap<ClientID, Client>,
        limit: usize,
    ) -> PyResult<bool> {
        let item = &self.blocks[index];
        if item.kind == BlockKind::XmlFragment {
            self.fragments.insert(index, Fragment::default());
        }
        // Advancing a client's clock is insufficient proof of coverage: a
        // partial update can start late or contain explicitly skipped clocks.
        let locate = |id: ID| {
            clients.get(&id.client)
                .and_then(|client| client.locate(self.blocks, id.clock))
                .filter(|&index| self.blocks[index].kind != BlockKind::Skip)
                .ok_or_else(unresolved_dependency)
        };
        let origin = item.origin.map(locate).transpose()?;
        let right = item.right_origin.map(locate).transpose()?;
        let owner = item.parent_id.map(locate).transpose()?
            .or_else(|| origin.and_then(|n| self.links[n].owner))
            .or_else(|| right.and_then(|n| self.links[n].owner));
        let Some(owner) = owner else { return Ok(false) };
        let Some(fragment) = self.fragments.get_mut(&owner) else { return Ok(false) };

        // Yrs can split an item at an interior clock. This model only links
        // whole blocks, so both anchors must be boundaries in the same fragment.
        let in_fragment = |n: &usize| self.links[*n].owner == Some(owner);
        let left_end = origin.filter(in_fragment).map(|n| self.blocks[n].last_id());
        let right_start = right.filter(in_fragment).map(|n| self.blocks[n].id);
        if item.origin != left_end || item.right_origin != right_start {
            return Err(PyValueError::new_err(
                "Fragment origin requires an unavailable block boundary",
            ));
        }

        // Follow Yrs Item::resolve_conflict: same-origin siblings use the client ID
        // tie-break; descendants can advance the insertion point past an earlier run.
        let mut left = origin;
        let mut other = left.map_or(fragment.head, |n| self.links[n].next);
        // A visit timestamp represents membership in the two Yrs walk sets:
        // after walk_start = seen on this walk; after accepted = still conflicting.
        let walk_start = self.total_visits;
        let mut accepted = walk_start;
        while let Some(candidate) = other {
            if Some(candidate) == right {
                break;
            }
            if self.total_visits == self.visit_budget {
                return Err(PyValueError::new_err("inspection work limit exceeded during conflict walk"));
            }
            self.total_visits += 1;
            self.links[candidate].last_visit = self.total_visits;
            fragment.visits += 1;
            if fragment.visits == limit {
                return Ok(true);
            }
            let prev = &self.blocks[candidate];
            if item.origin == prev.origin {
                if prev.id.client < item.id.client {
                    left = Some(candidate);
                    accepted = self.total_visits;
                } else if item.right_origin == prev.right_origin {
                    break;
                }
            } else if let Some(anchor) = self.links[candidate].origin {
                if self.links[anchor].last_visit <= walk_start {
                    break;
                }
                if self.links[anchor].last_visit <= accepted {
                    left = Some(candidate);
                    accepted = self.total_visits;
                }
            } else {
                break;
            }
            other = self.links[candidate].next;
        }
        let next = match left {
            Some(n) => self.links[n].next.replace(index),
            None => fragment.head.replace(index),
        };
        self.links[index] = Links { owner: Some(owner), next, origin, last_visit: 0 };
        Ok(false)
    }
}

fn exceeds_limit(blocks: &[UpdateBlock], limit: usize, visit_budget: usize) -> PyResult<bool> {
    let mut clients = HashMap::new();
    let mut start = 0;
    for group in blocks.chunk_by(|a, b| a.id.client == b.id.client) {
        let end = start + group.len();
        clients.insert(group[0].id.client, Client {
            blocks: start..end, next: start, clock: 0, waiting: false,
        });
        start = end;
    }
    let mut model = Model {
        blocks,
        links: vec![Links::default(); blocks.len()],
        fragments: HashMap::new(),
        total_visits: 0,
        visit_budget,
    };
    // Yrs drains clients in descending order, switching for one dependency
    // block at a time before retrying the waiting client.
    let mut order: Vec<_> = clients.keys().copied().collect();
    order.sort_unstable();
    let mut stack = Vec::new();
    for client in order.into_iter().rev() {
        stack.push(client);
        while let Some(&current) = stack.last() {
            let state = &clients[&current];
            let i = state.next;
            if i == state.blocks.end {
                stack.pop();
                continue;
            }
            let block = &blocks[i];
            if let Some(missing) = block.missing_dependency(&clients)? {
                clients.get_mut(&current).unwrap().waiting = true;
                stack.push(missing);
                continue;
            }
            if model.visit(i, &clients, limit)? {
                return Ok(true);
            }
            let state = clients.get_mut(&current).unwrap();
            state.next += 1;
            state.clock = block.id.clock + block.length;
            state.waiting = false;
            if stack.len() > 1 {
                stack.pop();
            }
        }
    }
    Ok(false)
}
