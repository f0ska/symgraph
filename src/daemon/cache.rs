use crate::application::Timings;

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};

pub(super) struct Cache<G> {
    state: Mutex<State<G>>,
    changed: Condvar,
}

struct State<G> {
    graph: Option<(String, Arc<G>)>,
    readers: usize,
    groups: VecDeque<Group<G>>,
}

struct Group<G> {
    tree: String,
    started: bool,
    waiters: Vec<(bool, mpsc::Sender<Access<G>>)>,
}

#[derive(Clone, Debug)]
pub(super) enum BuildError {
    TreeUnavailable,
    TreeChanged,
    Source(String),
}

pub(super) type Access<G> = (Result<(Option<Read<G>>, &'static str), BuildError>, Timings);

pub(super) struct Read<G> {
    graph: Option<Arc<G>>,
    cache: Arc<Cache<G>>,
}

impl<G> Read<G> {
    pub(super) fn graph(&self) -> &G {
        self.graph.as_deref().unwrap()
    }
}

impl<G> Drop for Read<G> {
    fn drop(&mut self) {
        if self.graph.is_none() {
            return;
        }
        drop(self.graph.take());
        self.cache.state.lock().unwrap().readers -= 1;
        self.cache.changed.notify_one();
    }
}

impl<G> Cache<G> {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                graph: None,
                readers: 0,
                groups: VecDeque::new(),
            }),
            changed: Condvar::new(),
        }
    }

    pub(super) fn admit(
        self: &Arc<Self>,
        tree: String,
        rebuild: bool,
    ) -> (mpsc::Receiver<Access<G>>, bool) {
        let (send, receive) = mpsc::channel();
        let mut state = self.state.lock().unwrap();
        if state.groups.is_empty()
            && !rebuild
            && let Some((cached, graph)) = &state.graph
            && *cached == tree
        {
            let graph = Arc::clone(graph);
            state.readers += 1;
            let read = Read {
                graph: Some(graph),
                cache: Arc::clone(self),
            };
            drop(state);
            let _ = send.send((Ok((Some(read), "hit")), Vec::new()));
            return (receive, false);
        }
        let start_builder = state.groups.is_empty();
        if let Some(group) = state.groups.back_mut()
            && group.tree == tree
            && (!rebuild || !group.started)
        {
            group.waiters.push((rebuild, send));
        } else {
            state.groups.push_back(Group {
                tree,
                started: false,
                waiters: vec![(rebuild, send)],
            });
        }
        (receive, start_builder)
    }

    pub(super) fn build_pending(
        self: &Arc<Self>,
        mut tree_at_extraction: impl FnMut() -> Option<String>,
        mut extract: impl FnMut(&mut Timings) -> Result<G, String>,
    ) {
        loop {
            let mut state = self.state.lock().unwrap();
            if state.groups.is_empty() {
                return;
            }
            state = self
                .changed
                .wait_while(state, |state| state.readers != 0)
                .unwrap();
            let old_graph = state.graph.take();
            drop(state);
            drop(old_graph);
            let mut state = self.state.lock().unwrap();
            let group = state.groups.front_mut().unwrap();
            group.started = true;
            let tree = group.tree.clone();
            drop(state);

            let mut timings = Vec::new();
            let result = match tree_at_extraction() {
                None => Err(BuildError::TreeUnavailable),
                Some(current) if current != tree => Err(BuildError::TreeChanged),
                Some(_) => extract(&mut timings)
                    .map(Arc::new)
                    .map_err(BuildError::Source),
            };
            let mut state = self.state.lock().unwrap();
            let group = state.groups.pop_front().unwrap();
            if let Ok(graph) = &result {
                state.graph = Some((tree, Arc::clone(graph)));
            }
            for (index, (rebuild, send)) in group.waiters.into_iter().enumerate() {
                let access = result
                    .as_ref()
                    .map(|graph| {
                        let read = (!rebuild).then(|| {
                            state.readers += 1;
                            Read {
                                graph: Some(Arc::clone(graph)),
                                cache: Arc::clone(self),
                            }
                        });
                        let outcome = if index == 0 { "built" } else { "shared" };
                        (read, outcome)
                    })
                    .map_err(Clone::clone);
                if let Err(mpsc::SendError((Ok((Some(mut read), _)), _))) =
                    send.send((access, timings.clone()))
                {
                    drop(read.graph.take());
                    state.readers -= 1;
                }
            }
            drop(result);
            if state.groups.is_empty() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
