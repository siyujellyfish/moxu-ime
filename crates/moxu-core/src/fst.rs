//! Minimal acyclic finite-state transducer over mode-prefixed UTF-8 keys.
//! Outputs are lexicographic key ordinals, not dictionary row IDs. Each
//! transition carries the number of earlier accepted keys skipped, allowing
//! equivalent suffix states to share storage regardless of posting contents.
use crate::lexicon::{Entry, InvalidResource, Mode};
use std::{collections::BTreeMap, ops::Range};

#[derive(Default)]
struct BuildNode {
    edges: BTreeMap<u8, usize>,
    terminal: bool,
}

#[derive(Clone, Copy)]
struct State {
    start: usize,
    len: usize,
    count: usize,
    terminal: bool,
}

struct Arc {
    byte: u8,
    target: usize,
    skip: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Cursor {
    state: usize,
    rank: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexStats {
    pub trie_nodes: usize,
    pub states: usize,
    pub transitions: usize,
    pub groups: usize,
    pub postings: usize,
}

pub(crate) struct Index {
    root: usize,
    states: Vec<State>,
    arcs: Vec<Arc>,
    groups: Vec<Range<usize>>,
    postings: Vec<usize>,
    trie_nodes: usize,
}

type Result<T> = std::result::Result<T, InvalidResource>;

impl Index {
    /// Entries must be sorted by mode/key/surface. The compiler validates
    /// uniqueness, UTF-8, lengths and resource size before this call.
    pub(crate) fn build(entries: &[Entry], max_nodes: usize) -> Result<Self> {
        let mut trie = vec![BuildNode::default()];
        let mut groups = Vec::new();
        let mut postings = Vec::with_capacity(entries.len());
        let mut start = 0;
        while start < entries.len() {
            let first = &entries[start];
            let mut end = start + 1;
            while end < entries.len()
                && entries[end].mode == first.mode
                && entries[end].key == first.key
            {
                end += 1;
            }
            let mut node = 0;
            for byte in std::iter::once(first.mode as u8).chain(first.key.bytes()) {
                node = if let Some(&next) = trie[node].edges.get(&byte) {
                    next
                } else {
                    if trie.len() >= max_nodes {
                        return Err(InvalidResource);
                    }
                    let next = trie.len();
                    trie.push(BuildNode::default());
                    trie[node].edges.insert(byte, next);
                    next
                };
            }
            trie[node].terminal = true;
            let begin = postings.len();
            postings.extend(start..end);
            postings[begin..].sort_unstable_by(|&a, &b| {
                entries[b]
                    .score
                    .cmp(&entries[a].score)
                    .then_with(|| entries[a].surface.cmp(&entries[b].surface))
            });
            groups.push(begin..postings.len());
            start = end;
        }

        // Children always have larger construction IDs than their parents.
        // Intern equal (terminal, labelled successor) signatures bottom-up.
        // Counts and ordinal outputs depend only on this signature.
        type Signature = (bool, Vec<(u8, usize)>);
        let trie_nodes = trie.len();
        let mut intern: BTreeMap<Signature, usize> = BTreeMap::new();
        let mut mapping = vec![0; trie_nodes];
        let mut states: Vec<State> = Vec::new();
        let mut arcs = Vec::new();
        for (id, node) in trie.into_iter().enumerate().rev() {
            let edges: Vec<_> = node
                .edges
                .into_iter()
                .map(|(byte, target)| (byte, mapping[target]))
                .collect();
            let signature = (node.terminal, edges);
            if let Some(&state) = intern.get(&signature) {
                mapping[id] = state;
                continue;
            }
            let start = arcs.len();
            let mut count = usize::from(node.terminal);
            for &(byte, target) in &signature.1 {
                arcs.push(Arc {
                    byte,
                    target,
                    skip: count,
                });
                count = count
                    .checked_add(states[target].count)
                    .ok_or(InvalidResource)?;
                if count > groups.len() {
                    return Err(InvalidResource);
                }
            }
            let state = states.len();
            states.push(State {
                start,
                len: arcs.len() - start,
                count,
                terminal: node.terminal,
            });
            intern.insert(signature, state);
            mapping[id] = state;
        }
        let root = mapping[0];
        if states[root].count != groups.len() {
            return Err(InvalidResource);
        }
        Ok(Self {
            root,
            states,
            arcs,
            groups,
            postings,
            trie_nodes,
        })
    }

    pub(crate) fn step(&self, cursor: Cursor, byte: u8) -> Option<Cursor> {
        let state = self.states[cursor.state];
        let edges = &self.arcs[state.start..state.start + state.len];
        let edge = &edges[edges.binary_search_by_key(&byte, |arc| arc.byte).ok()?];
        Some(Cursor {
            state: edge.target,
            rank: cursor.rank + edge.skip,
        })
    }

    pub(crate) fn mode(&self, mode: Mode) -> Option<Cursor> {
        self.step(
            Cursor {
                state: self.root,
                rank: 0,
            },
            mode as u8,
        )
    }

    pub(crate) fn find(&self, mode: Mode, key: &str) -> Option<Cursor> {
        let mut cursor = self.mode(mode)?;
        for byte in key.bytes() {
            cursor = self.step(cursor, byte)?;
        }
        Some(cursor)
    }

    pub(crate) fn exact(&self, cursor: Cursor) -> &[usize] {
        if self.states[cursor.state].terminal {
            &self.postings[self.groups[cursor.rank].clone()]
        } else {
            &[]
        }
    }

    /// Accepted keys under this prefix form a contiguous range of ordinals.
    pub(crate) fn prefix(&self, cursor: Cursor) -> &[usize] {
        let count = self.states[cursor.state].count;
        if count == 0 {
            return &[];
        }
        let start = self.groups[cursor.rank].start;
        let end = self.groups[cursor.rank + count - 1].end;
        &self.postings[start..end]
    }

    /// Canonical little-endian MXF1: header, states, arcs, groups, postings.
    /// All offsets are indices, never native pointers or Rust struct layouts.
    pub(crate) fn encode(&self) -> Vec<u8> {
        fn put(out: &mut Vec<u8>, n: usize) {
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
        let mut out = b"MXF1".to_vec();
        for n in [
            self.root,
            self.trie_nodes,
            self.states.len(),
            self.arcs.len(),
            self.groups.len(),
            self.postings.len(),
        ] {
            put(&mut out, n);
        }
        for state in &self.states {
            for n in [
                state.start,
                state.len,
                state.count,
                usize::from(state.terminal),
            ] {
                put(&mut out, n);
            }
        }
        for arc in &self.arcs {
            for n in [usize::from(arc.byte), arc.target, arc.skip] {
                put(&mut out, n);
            }
        }
        for group in &self.groups {
            put(&mut out, group.start);
            put(&mut out, group.end);
        }
        for &id in &self.postings {
            put(&mut out, id);
        }
        out
    }

    /// Validate without building a temporary trie. Topological state order,
    /// contiguous ranges, sorted labels and ordinal counts are checked before
    /// traversing the index. Then prove each accepted key and posting against
    /// the canonical rows. No unchecked offset from the file is dereferenced.
    pub(crate) fn decode(bytes: &[u8], entries: &[Entry], max_nodes: usize) -> Result<Self> {
        fn take(bytes: &mut &[u8]) -> Result<usize> {
            let word = bytes.get(..4).ok_or(InvalidResource)?;
            let n = u32::from_le_bytes(word.try_into().map_err(|_| InvalidResource)?) as usize;
            *bytes = &bytes[4..];
            Ok(n)
        }
        let mut bytes = bytes.strip_prefix(b"MXF1").ok_or(InvalidResource)?;
        let root = take(&mut bytes)?;
        let trie_nodes = take(&mut bytes)?;
        let state_count = take(&mut bytes)?;
        let arc_count = take(&mut bytes)?;
        let group_count = take(&mut bytes)?;
        let posting_count = take(&mut bytes)?;
        if state_count == 0
            || state_count > trie_nodes
            || trie_nodes > max_nodes
            || root != state_count - 1
            || arc_count >= max_nodes
            || group_count > entries.len()
            || posting_count != entries.len()
        {
            return Err(InvalidResource);
        }
        // All header counts are now bounded by caller-validated limits.
        if bytes.len() != state_count * 16 + arc_count * 12 + group_count * 8 + posting_count * 4 {
            return Err(InvalidResource);
        }
        let mut states = Vec::with_capacity(state_count);
        let mut next_arc = 0;
        for _ in 0..state_count {
            let start = take(&mut bytes)?;
            let len = take(&mut bytes)?;
            let count = take(&mut bytes)?;
            let terminal = take(&mut bytes)?;
            if start != next_arc
                || len > 256
                || len > arc_count - start
                || count > group_count
                || terminal > 1
                || (count == 0 && group_count != 0)
            {
                return Err(InvalidResource);
            }
            next_arc += len;
            states.push(State {
                start,
                len,
                count,
                terminal: terminal == 1,
            });
        }
        if next_arc != arc_count || states[root].count != group_count || states[root].terminal {
            return Err(InvalidResource);
        }
        let mut arcs = Vec::with_capacity(arc_count);
        for (id, state) in states.iter().enumerate() {
            let mut previous = None;
            let mut count = usize::from(state.terminal);
            for _ in 0..state.len {
                let byte = u8::try_from(take(&mut bytes)?).map_err(|_| InvalidResource)?;
                let target = take(&mut bytes)?;
                let skip = take(&mut bytes)?;
                if target >= id || skip != count || previous.is_some_and(|p| p >= byte) {
                    return Err(InvalidResource);
                }
                count = count
                    .checked_add(states[target].count)
                    .ok_or(InvalidResource)?;
                if count > group_count {
                    return Err(InvalidResource);
                }
                arcs.push(Arc { byte, target, skip });
                previous = Some(byte);
            }
            if count != state.count {
                return Err(InvalidResource);
            }
        }
        let mut reachable = vec![false; state_count];
        reachable[root] = true;
        for (id, state) in states.iter().enumerate().rev() {
            if !reachable[id] {
                return Err(InvalidResource);
            }
            for arc in &arcs[state.start..state.start + state.len] {
                reachable[arc.target] = true;
            }
        }
        let mut groups = Vec::with_capacity(group_count);
        let mut next = 0;
        for _ in 0..group_count {
            let start = take(&mut bytes)?;
            let end = take(&mut bytes)?;
            if start != next || end <= start || end > posting_count {
                return Err(InvalidResource);
            }
            groups.push(start..end);
            next = end;
        }
        if next != posting_count {
            return Err(InvalidResource);
        }
        let mut postings = Vec::with_capacity(posting_count);
        for _ in 0..posting_count {
            let id = take(&mut bytes)?;
            if id >= entries.len() {
                return Err(InvalidResource);
            }
            postings.push(id);
        }
        let index = Self {
            root,
            states,
            arcs,
            groups,
            postings,
            trie_nodes,
        };
        let mut start = 0;
        let mut ordinal = 0;
        let mut seen = vec![false; entries.len()];
        let mut previous_key: Option<&Entry> = None;
        let mut actual_trie_nodes = 1usize;
        while start < entries.len() {
            let first = &entries[start];
            let mut end = start + 1;
            while end < entries.len()
                && entries[end].mode == first.mode
                && entries[end].key == first.key
            {
                end += 1;
            }
            let common = previous_key
                .filter(|p| p.mode == first.mode)
                .map_or(0, |p| {
                    1 + p
                        .key
                        .bytes()
                        .zip(first.key.bytes())
                        .take_while(|(a, b)| a == b)
                        .count()
                });
            actual_trie_nodes += 1 + first.key.len() - common;
            if actual_trie_nodes > max_nodes {
                return Err(InvalidResource);
            }
            previous_key = Some(first);
            let cursor = index.find(first.mode, &first.key).ok_or(InvalidResource)?;
            if cursor.rank != ordinal {
                return Err(InvalidResource);
            }
            let ids = index.exact(cursor);
            if ids.len() != end - start {
                return Err(InvalidResource);
            }
            let mut previous: Option<&Entry> = None;
            for &id in ids {
                if !(start..end).contains(&id) || seen[id] {
                    return Err(InvalidResource);
                }
                let row = &entries[id];
                if previous.is_some_and(|p| {
                    p.score < row.score || (p.score == row.score && p.surface >= row.surface)
                }) {
                    return Err(InvalidResource);
                }
                previous = Some(row);
                seen[id] = true;
            }
            ordinal += 1;
            start = end;
        }
        if ordinal != group_count || actual_trie_nodes != trie_nodes || seen.iter().any(|&v| !v) {
            return Err(InvalidResource);
        }
        Ok(index)
    }

    pub(crate) fn stats(&self) -> IndexStats {
        IndexStats {
            trie_nodes: self.trie_nodes,
            states: self.states.len(),
            transitions: self.arcs.len(),
            groups: self.groups.len(),
            postings: self.postings.len(),
        }
    }
}
