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
