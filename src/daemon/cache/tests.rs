use super::*;
use std::thread;
use std::time::Duration;

fn result<G>(
    receive: mpsc::Receiver<Access<G>>,
) -> Result<(Option<Read<G>>, &'static str), BuildError> {
    receive.recv_timeout(Duration::from_secs(5)).unwrap().0
}

fn reader<G>(receive: mpsc::Receiver<Access<G>>) -> (Read<G>, &'static str) {
    let (value, status) = result(receive).unwrap();
    (value.unwrap(), status)
}

#[test]
fn shared_readers_hold_the_old_graph_until_the_replacement_can_build() {
    struct Graph(u8, Option<mpsc::Sender<()>>);
    impl Drop for Graph {
        fn drop(&mut self) {
            if let Some(send) = self.1.take() {
                send.send(()).unwrap();
            }
        }
    }

    let cache = Arc::new(Cache::new());
    let (released, release_observed) = mpsc::channel();
    let (first, start) = cache.admit("A".into(), false);
    assert!(start);
    let (second, start) = cache.admit("A".into(), false);
    assert!(!start);
    cache.build_pending(
        || Some("A".into()),
        |_| Ok(Graph(1, Some(released.clone()))),
    );
    let (one, status) = reader(first);
    assert_eq!(status, "built");
    let (two, status) = reader(second);
    assert_eq!(status, "shared");
    let (warm, start) = cache.admit("A".into(), false);
    assert!(!start);
    let (three, status) = reader(warm);
    assert_eq!(status, "hit");
    assert_eq!((one.graph().0, two.graph().0, three.graph().0), (1, 1, 1));

    let (replacement, start) = cache.admit("A".into(), true);
    assert!(start);
    let (waiting, start) = cache.admit("A".into(), false);
    assert!(!start);
    assert!(matches!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let release_observed = Mutex::new(release_observed);
    thread::scope(|scope| {
        let cache = &cache;
        let release_observed = &release_observed;
        scope.spawn(move || {
            cache.build_pending(
                || {
                    release_observed
                        .lock()
                        .unwrap()
                        .try_recv()
                        .expect("old graph dropped before tree recheck");
                    Some("A".into())
                },
                |_| Ok(Graph(2, None)),
            );
        });
        drop(one);
        drop(two);
        assert!(matches!(
            release_observed.lock().unwrap().try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        drop(three);
        assert!(result(replacement).unwrap().0.is_none());
        assert_eq!(reader(waiting).0.graph().0, 2);
    });
}

#[test]
fn shared_build_failures_leave_an_empty_cache_and_allow_retry() {
    let cache = Arc::new(Cache::new());
    let (first, start) = cache.admit("A".into(), false);
    assert!(start);
    let (second, start) = cache.admit("A".into(), true);
    assert!(!start);
    cache.build_pending(|| Some("A".into()), |_| Err("source failed".into()));
    for response in [first, second] {
        assert!(
            matches!(result(response), Err(BuildError::Source(error)) if error == "source failed")
        );
    }
    let (retry, start) = cache.admit("A".into(), false);
    assert!(start);
    cache.build_pending(|| Some("A".into()), |_| Ok(42));
    assert_eq!(*reader(retry).0.graph(), 42);
}

#[test]
fn rebuild_after_extraction_gets_a_fresh_graph() {
    let cache = Arc::new(Cache::new());
    let working_value = Mutex::new(1);
    let (extracted, extraction_observed) = mpsc::channel();
    let (publish, publication_allowed) = mpsc::channel();
    let (initial, start) = cache.admit("A".into(), false);
    assert!(start);
    thread::scope(|scope| {
        let cache = &cache;
        let working_value = &working_value;
        scope.spawn(move || {
            let mut first = true;
            cache.build_pending(
                || Some("A".into()),
                |_| {
                    let value = *working_value.lock().unwrap();
                    if first {
                        first = false;
                        extracted.send(()).unwrap();
                        publication_allowed
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                    }
                    Ok(value)
                },
            );
        });
        extraction_observed
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        *working_value.lock().unwrap() = 2;
        let (rebuild, start) = cache.admit("A".into(), true);
        assert!(!start);
        let (following, start) = cache.admit("A".into(), false);
        assert!(!start);
        publish.send(()).unwrap();
        assert_eq!(*reader(initial).0.graph(), 1);
        let (updated, status) = result(rebuild).unwrap();
        assert!(updated.is_none());
        assert_eq!(status, "built");
        assert_eq!(*reader(following).0.graph(), 2);
    });
    let (warm, start) = cache.admit("A".into(), false);
    assert!(!start);
    assert_eq!(*reader(warm).0.graph(), 2);
}

#[test]
fn tree_recheck_after_reader_drain_preserves_a_b_a_order() {
    for unavailable in [false, true] {
        let cache = Arc::new(Cache::new());
        let (first, _) = cache.admit("A".into(), false);
        cache.build_pending(|| Some("A".into()), |_| Ok(1));
        let active = reader(first).0;
        let current = Mutex::new(Some("B".to_owned()));
        let (middle, start) = cache.admit("B".into(), false);
        assert!(start);
        let (last, start) = cache.admit("A".into(), false);
        assert!(!start);

        thread::scope(|scope| {
            let (rechecked, observed) = mpsc::channel();
            let (advance, next) = mpsc::channel();
            let current = &current;
            let cache = &cache;
            scope.spawn(move || {
                let mut first_check = true;
                cache.build_pending(
                    || {
                        if first_check {
                            first_check = false;
                            let snapshot = current.lock().unwrap().clone();
                            rechecked.send(()).unwrap();
                            return snapshot;
                        }
                        next.recv_timeout(Duration::from_secs(5)).unwrap();
                        current.lock().unwrap().clone()
                    },
                    |_| Ok(2),
                );
            });
            assert!(matches!(
                observed.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            *current.lock().unwrap() = (!unavailable).then(|| "A".to_owned());
            drop(active);
            observed.recv_timeout(Duration::from_secs(5)).unwrap();
            let failed = result(middle);
            if unavailable {
                assert!(matches!(failed, Err(BuildError::TreeUnavailable)));
            } else {
                assert!(matches!(failed, Err(BuildError::TreeChanged)));
            }
            *current.lock().unwrap() = Some("A".into());
            advance.send(()).unwrap();
            assert_eq!(*reader(last).0.graph(), 2);
        });
    }
}
