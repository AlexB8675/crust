//! Work on many threads, with results that don't depend on them.
//!
//! See `docs/compiler/overview.md`.

use std::panic::resume_unwind;
use std::sync::{Mutex, MutexGuard};
use std::thread;

/// The stack of every thread that walks through a syntax tree, or through what is made from it. Windows only provides
/// the part that is used.
pub const STACK_BYTES: usize = 256 * 1024 * 1024;

/// How much a thread takes at once, in bytes of source: about 2,000 lines. Another thread isn't worth its start for
/// less.
const GROUP: usize = 80_000;

/// More threads than this don't make anything faster, since they wait for each other when they need memory.
const MOST_THREADS: usize = 8;

/// The most that `CRUST_THREADS` can ask for. Starting thousands of threads takes longer than any work.
const MOST_WANTED: usize = 256;

/// How many threads work at the same time, at most: the variable `CRUST_THREADS`, or else the number of processors.
pub fn thread_count() -> usize {
    let processors = || thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS);
    wanted_threads().unwrap_or_else(processors)
}

fn wanted_threads() -> Option<usize> {
    let count: usize = std::env::var("CRUST_THREADS").ok()?.parse().ok()?;
    (count > 0).then_some(count.min(MOST_WANTED))
}

/// Runs `work` on every item, and returns the results in the order of the items.
///
/// `weight` says how many bytes of source an item stands for, roughly. A small amount of work is done on this thread
/// alone, unless `CRUST_THREADS` is set, which lets tests use many threads for small programs. If `work` panics, no
/// more groups of items are begun, and the panic goes on in the caller.
pub fn map<T: Send, R: Send>(
    items: impl IntoIterator<Item = T>,
    weight: impl Fn(&T) -> usize,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let items: Vec<T> = items.into_iter().collect();
    let total: usize = items.iter().map(&weight).sum();
    let (threads, least) = match wanted_threads() {
        // Some groups take longer than others, so each thread gets several.
        Some(count) => (count, total / count.saturating_mul(4)),
        None => (thread_count().min(total / GROUP), GROUP),
    };
    if threads <= 1 {
        return items.into_iter().map(work).collect();
    }

    let groups = groups(items, weight, least);
    let threads = threads.min(groups.len());
    let queue = Queue(Mutex::new(groups.into_iter().enumerate()));
    let run = || {
        let _stop = StopOnPanic(&queue);
        let groups = std::iter::from_fn(|| queue.lock().next());
        groups.map(|(index, group)| (index, group.into_iter().map(&work).collect())).collect::<Vec<_>>()
    };
    let mut done: Vec<(usize, Vec<R>)> = thread::scope(|scope| {
        let start = || thread::Builder::new().stack_size(STACK_BYTES).spawn_scoped(scope, run);
        // If the system can't start all of them, the others do the work.
        let others: Vec<_> = (1..threads).map_while(|_| start().ok()).collect();
        let mut done = run();
        for thread in others {
            done.extend(thread.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().flat_map(|(_, results)| results).collect()
}

/// Divides items into groups that weigh at least `least`, except for the last one.
fn groups<T>(items: Vec<T>, weight: impl Fn(&T) -> usize, least: usize) -> Vec<Vec<T>> {
    let mut groups = Vec::new();
    let (mut group, mut total) = (Vec::new(), 0);
    for item in items {
        total += weight(&item);
        group.push(item);
        if total >= least {
            groups.push(std::mem::take(&mut group));
            total = 0;
        }
    }
    if !group.is_empty() {
        groups.push(group);
    }
    groups
}

/// The groups that no thread has taken yet.
struct Queue<Q>(Mutex<Q>);

impl<Q> Queue<Q> {
    fn lock(&self) -> MutexGuard<'_, Q> {
        self.0.lock().expect("nothing panics while the queue is locked")
    }
}

/// Empties the queue if its thread panics, so that the other threads end soon.
struct StopOnPanic<'a, Q: Iterator>(&'a Queue<Q>);

impl<Q: Iterator> Drop for StopOnPanic<'_, Q> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.lock().by_ref().for_each(drop);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn results_keep_their_order() {
        let work = |item: usize| {
            // The first ones take the longest.
            if item.is_multiple_of(1_000) {
                thread::sleep(Duration::from_millis((10 - item as u64 / 1_000) / 2));
            }
            (item, thread::current().id())
        };
        let results = map(0..10_000, |_| GROUP / 100, work);
        assert!(results.iter().map(|(item, _)| *item).eq(0..10_000));
        let threads: HashSet<_> = results.iter().map(|(_, thread)| *thread).collect();
        assert!(threads.len() > 1 || thread_count() == 1);
    }

    #[test]
    fn little_work_stays_on_this_thread() {
        let threads = map(0..100, |_| GROUP / 100, |_| thread::current().id());
        assert!(threads.iter().all(|thread| *thread == thread::current().id()));
        assert!(map(0..0, |_| 1, |item: i32| item).is_empty());
    }

    #[test]
    fn one_large_item_is_enough_for_a_group() {
        let weights = [1, 1, 5 * GROUP, 1, 1, 7 * GROUP, 1];
        let groups = groups(weights.to_vec(), |weight| *weight, GROUP);
        assert_eq!(groups, [vec![1, 1, 5 * GROUP], vec![1, 1, 7 * GROUP], vec![1]]);
    }

    #[test]
    fn a_panic_in_one_job_reaches_the_caller() {
        // The panic can happen on another thread or on this one.
        for bad in [0, 1, 700, 9_999] {
            let done = AtomicUsize::new(0);
            let work = |item| {
                if item == bad {
                    panic!("item {item}");
                }
                thread::sleep(Duration::from_micros(10));
                done.fetch_add(1, Ordering::Relaxed);
            };
            let result = catch_unwind(AssertUnwindSafe(|| map(0..10_000, |_| GROUP / 10, work)));
            let message = *result.unwrap_err().downcast::<String>().unwrap();
            assert_eq!(message, format!("item {bad}"));
            assert!(bad > 700 || done.load(Ordering::Relaxed) < 9_000, "no new jobs start");
        }
    }
}
