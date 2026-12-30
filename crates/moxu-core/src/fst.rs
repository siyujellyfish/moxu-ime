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

/// Runtime retains the canonical validated little-endian MXF1 image.
/// All accesses use safe byte decoding, not native struct casts. This
/// storage boundary is deliberately owned; file mapping is separate.
pub(crate) struct Index {
    bytes: Box<[u8]>,
    root: usize,
    trie_nodes: usize,
    state_count: usize,
    arc_count: usize,
    group_count: usize,
    posting_count: usize,
    arcs_at: usize,
    groups_at: usize,
    postings_at: usize,
}

const HEADER_BYTES: usize = 28;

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
        // Serialize the compiler's temporary graph, then retain only
        // the validated canonical image. No parallel native runtime graph.
        fn put(out: &mut Vec<u8>, n: usize) {
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
        let mut out = b"MXF1".to_vec();
        for n in [
            root,
            trie_nodes,
            states.len(),
            arcs.len(),
            groups.len(),
            postings.len(),
        ] {
            put(&mut out, n);
        }
        for state in states {
            for n in [
                state.start,
                state.len,
                state.count,
                usize::from(state.terminal),
            ] {
                put(&mut out, n);
            }
        }
        for arc in arcs {
            for n in [usize::from(arc.byte), arc.target, arc.skip] {
                put(&mut out, n);
            }
        }
        for group in groups {
            put(&mut out, group.start);
            put(&mut out, group.end);
        }
        for id in postings {
            put(&mut out, id);
        }
        Self::decode_owned(out, entries, max_nodes)
    }

    fn word(&self, offset: usize) -> usize {
        u32::from_le_bytes(
            self.bytes[offset..offset + 4]
                .try_into()
                .expect("validated MXF1 word"),
        ) as usize
    }

    fn state(&self, id: usize) -> State {
        let at = HEADER_BYTES + id * 16;
        State {
            start: self.word(at),
            len: self.word(at + 4),
            count: self.word(at + 8),
            terminal: self.word(at + 12) != 0,
        }
    }

    fn arc(&self, id: usize) -> Arc {
        let at = self.arcs_at + id * 12;
        Arc {
            byte: self.word(at) as u8,
            target: self.word(at + 4),
            skip: self.word(at + 8),
        }
    }

    fn group(&self, id: usize) -> Range<usize> {
        let at = self.groups_at + id * 8;
        self.word(at)..self.word(at + 4)
    }

    fn postings(&self, range: Range<usize>) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.bytes[self.postings_at + range.start * 4..self.postings_at + range.end * 4]
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().expect("validated posting")) as usize)
    }

    pub(crate) fn step(&self, cursor: Cursor, byte: u8) -> Option<Cursor> {
        let state = self.state(cursor.state);
        let mut low = state.start;
        let mut high = state.start + state.len;
        while low < high {
            let mid = low + (high - low) / 2;
            let edge = self.arc(mid);
            match edge.byte.cmp(&byte) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => {
                    return Some(Cursor {
                        state: edge.target,
                        rank: cursor.rank + edge.skip,
                    });
                }
            }
        }
        None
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

    pub(crate) fn exact(&self, cursor: Cursor) -> impl ExactSizeIterator<Item = usize> + '_ {
        let range = if self.state(cursor.state).terminal {
            self.group(cursor.rank)
        } else {
            0..0
        };
        self.postings(range)
    }

    /// Accepted keys under this prefix form a contiguous range of ordinals.
    pub(crate) fn prefix(&self, cursor: Cursor) -> impl ExactSizeIterator<Item = usize> + '_ {
        let count = self.state(cursor.state).count;
        let range = if count == 0 {
            0..0
        } else {
            self.group(cursor.rank).start..self.group(cursor.rank + count - 1).end
        };
        self.postings(range)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        self.bytes.to_vec()
    }

    /// Validate the exact owned image before exposing it to lookup. Check
    /// header sizes, topology, contiguous ranges, sorted labels, ordinal
    /// counts and all row identities, with no native graph allocation.
    pub(crate) fn decode_owned(
        bytes: Vec<u8>,
        entries: &[Entry],
        max_nodes: usize,
    ) -> Result<Self> {
        fn take(bytes: &mut &[u8]) -> Result<usize> {
            let word = bytes.get(..4).ok_or(InvalidResource)?;
            let n = u32::from_le_bytes(word.try_into().map_err(|_| InvalidResource)?) as usize;
            *bytes = &bytes[4..];
            Ok(n)
        }
        let mut header = bytes.strip_prefix(b"MXF1").ok_or(InvalidResource)?;
        let root = take(&mut header)?;
        let trie_nodes = take(&mut header)?;
        let state_count = take(&mut header)?;
        let arc_count = take(&mut header)?;
        let group_count = take(&mut header)?;
        let posting_count = take(&mut header)?;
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
        // Counts are bounded by validated resource row/node limits.
        if header.len() != state_count * 16 + arc_count * 12 + group_count * 8 + posting_count * 4 {
            return Err(InvalidResource);
        }
        let arcs_at = HEADER_BYTES + state_count * 16;
        let groups_at = arcs_at + arc_count * 12;
        let postings_at = groups_at + group_count * 8;
        let index = Self {
            bytes: bytes.into_boxed_slice(),
            root,
            trie_nodes,
            state_count,
            arc_count,
            group_count,
            posting_count,
            arcs_at,
            groups_at,
            postings_at,
        };
        let mut next_arc = 0;
        for id in 0..state_count {
            let state = index.state(id);
            if state.start != next_arc
                || state.start > arc_count
                || state.len > 256
                || state.len > arc_count - state.start
                || state.count > group_count
                || index.word(HEADER_BYTES + id * 16 + 12) > 1
                || (state.count == 0 && group_count != 0)
            {
                return Err(InvalidResource);
            }
            next_arc += state.len;
        }
        if next_arc != arc_count
            || index.state(root).count != group_count
            || index.state(root).terminal
        {
            return Err(InvalidResource);
        }
        for id in 0..state_count {
            let state = index.state(id);
            let mut previous = None;
            let mut count = usize::from(state.terminal);
            for arc_id in state.start..state.start + state.len {
                let arc = index.arc(arc_id);
                if index.word(arcs_at + arc_id * 12) > u8::MAX as usize
                    || arc.target >= id
                    || arc.skip != count
                    || previous.is_some_and(|p| p >= arc.byte)
                {
                    return Err(InvalidResource);
                }
                count = count
                    .checked_add(index.state(arc.target).count)
                    .ok_or(InvalidResource)?;
                if count > group_count {
                    return Err(InvalidResource);
                }
                previous = Some(arc.byte);
            }
            if count != state.count {
                return Err(InvalidResource);
            }
        }
        let mut reachable = vec![false; state_count];
        reachable[root] = true;
        for id in (0..state_count).rev() {
            if !reachable[id] {
                return Err(InvalidResource);
            }
            let state = index.state(id);
            for arc_id in state.start..state.start + state.len {
                reachable[index.arc(arc_id).target] = true;
            }
        }
        let mut next = 0;
        for id in 0..group_count {
            let group = index.group(id);
            if group.start != next || group.end <= group.start || group.end > posting_count {
                return Err(InvalidResource);
            }
            next = group.end;
        }
        if next != posting_count
            || index
                .postings(0..posting_count)
                .any(|id| id >= entries.len())
        {
            return Err(InvalidResource);
        }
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
            for id in ids {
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
            states: self.state_count,
            transitions: self.arc_count,
            groups: self.group_count,
            postings: self.posting_count,
        }
    }
}
