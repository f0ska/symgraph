use crate::application::Timings;

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};

use symgraph_php::TargetVersion;

pub(super) struct Cache<S> {
    state: Mutex<State<S>>,
    changed: Condvar,
}

struct State<S> {
    snapshot: Option<(String, Arc<S>)>,
    readers: usize,
    groups: VecDeque<Group<S>>,
}

struct Group<S> {
    tree: String,
    target: TargetVersion,
    started: bool,
    analyze: bool,
    waiters: Vec<mpsc::Sender<Access<S>>>,
}

#[derive(Clone, Debug)]
pub(super) enum BuildError {
    TreeUnavailable,
    TreeChanged,
    Source(String),
}

pub(super) type Access<S> = (Result<(Read<S>, &'static str), BuildError>, Timings);

pub(super) struct Read<S> {
    snapshot: Option<Arc<S>>,
    cache: Arc<Cache<S>>,
}

impl<S> Read<S> {
    pub(super) fn snapshot(&self) -> &S {
        self.snapshot.as_deref().unwrap()
    }
}

impl<S> Drop for Read<S> {
    fn drop(&mut self) {
        if self.snapshot.is_none() {
            return;
        }
        drop(self.snapshot.take());
        self.cache.state.lock().unwrap().readers -= 1;
        self.cache.changed.notify_one();
    }
}

impl<S> Cache<S> {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                snapshot: None,
                readers: 0,
                groups: VecDeque::new(),
            }),
            changed: Condvar::new(),
        }
    }

    /// Without `fresh`, a cached or pending snapshot of `tree` with any PHP target serves the
    /// request. Otherwise it needs an extraction for this target that has not started.
    pub(super) fn admit(
        self: &Arc<Self>,
        tree: String,
        fresh: Option<TargetVersion>,
        analyze: bool,
    ) -> (mpsc::Receiver<Access<S>>, bool) {
        let (send, receive) = mpsc::channel();
        let mut state = self.state.lock().unwrap();
        if state.groups.is_empty()
            && fresh.is_none()
            && let Some((cached, snapshot)) = &state.snapshot
            && *cached == tree
        {
            let snapshot = Arc::clone(snapshot);
            state.readers += 1;
            let read = Read {
                snapshot: Some(snapshot),
                cache: Arc::clone(self),
            };
            drop(state);
            let _ = send.send((Ok((read, "hit")), Vec::new()));
            return (receive, false);
        }
        let start_builder = state.groups.is_empty();
        if let Some(group) = state.groups.back_mut()
            && group.tree == tree
            && fresh.is_none_or(|target| !group.started && group.target == target)
        {
            group.analyze |= analyze;
            group.waiters.push(send);
        } else {
            state.groups.push_back(Group {
                tree,
                target: fresh.unwrap_or_default(),
                started: false,
                analyze,
                waiters: vec![send],
            });
        }
        (receive, start_builder)
    }

    pub(super) fn build_pending(
        self: &Arc<Self>,
        mut tree_at_extraction: impl FnMut() -> Option<String>,
        mut extract: impl FnMut(TargetVersion, bool, &mut Timings) -> Result<S, String>,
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
            let old_snapshot = state.snapshot.take();
            drop(state);
            drop(old_snapshot);
            let mut state = self.state.lock().unwrap();
            let group = state.groups.front_mut().unwrap();
            group.started = true;
            let tree = group.tree.clone();
            let target = group.target;
            let analyze = group.analyze;
            drop(state);

            let mut timings = Vec::new();
            let result = match tree_at_extraction() {
                None => Err(BuildError::TreeUnavailable),
                Some(current) if current != tree => Err(BuildError::TreeChanged),
                Some(_) => extract(target, analyze, &mut timings)
                    .map(Arc::new)
                    .map_err(BuildError::Source),
            };
            let mut state = self.state.lock().unwrap();
            let group = state.groups.pop_front().unwrap();
            if let Ok(snapshot) = &result {
                state.snapshot = Some((tree, Arc::clone(snapshot)));
            }
            for (index, send) in group.waiters.into_iter().enumerate() {
                let access = result
                    .as_ref()
                    .map(|snapshot| {
                        state.readers += 1;
                        let read = Read {
                            snapshot: Some(Arc::clone(snapshot)),
                            cache: Arc::clone(self),
                        };
                        let outcome = if index == 0 { "built" } else { "shared" };
                        (read, outcome)
                    })
                    .map_err(Clone::clone);
                if let Err(mpsc::SendError((Ok((mut read, _)), _))) =
                    send.send((access, timings.clone()))
                {
                    drop(read.snapshot.take());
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
