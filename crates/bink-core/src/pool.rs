// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Threads that wait between frames, for the option of decoding slices side by side. The total work does not get less by it.
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

unsafe extern "C" {
    fn qos_class_self() -> u32;
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

/// If the helpers of all pools add up their CPU time. Off, it costs nothing.
pub static COUNT_TIME: AtomicBool = AtomicBool::new(false);
/// Nanoseconds that the helpers worked while [`COUNT_TIME`] was on.
pub static HELPER_TIME: AtomicU64 = AtomicU64::new(0);

/// CPU time of this thread in nanoseconds.
pub fn thread_time() -> u64 {
    const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
    // SAFETY: a plain call of the system.
    unsafe { clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) }
}

/// A call for each number below `count`, with the address of the closure and the function that knows its type.
#[derive(Clone, Copy)]
struct Task {
    call: unsafe fn(*const (), usize),
    data: *const (),
    count: usize,
}
// SAFETY: `Pool::run` returns only after every thread has let go of the task, and asks for a closure that can be shared.
unsafe impl Send for Task {}

#[derive(Default)]
struct State {
    /// Counts the tasks; a thread that has seen a lower number has work to do.
    round: u64,
    task: Option<Task>,
    busy: usize,
    panicked: bool,
    over: bool,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    begin: Condvar,
    end: Condvar,
    next: AtomicUsize,
}
impl Shared {
    fn work(&self, t: Task) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= t.count {
                return;
            }
            // SAFETY: the closure lives until `run` returns.
            unsafe { (t.call)(t.data, i) };
        }
    }
}

pub struct Pool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}
impl Pool {
    /// `helpers` threads beside the one that calls `run`, with the same quality of service as the one that makes the pool.
    pub fn new(helpers: usize) -> Pool {
        let shared = Arc::new(Shared::default());
        // SAFETY: plain calls of the system.
        let class = unsafe { qos_class_self() };
        let threads = (0..helpers)
            .map(|_| {
                let shared = shared.clone();
                std::thread::spawn(move || {
                    // SAFETY: as above.
                    unsafe { pthread_set_qos_class_self_np(class, 0) };
                    let mut seen = 0;
                    loop {
                        let mut s = shared.state.lock().unwrap();
                        while s.round == seen && !s.over {
                            s = shared.begin.wait(s).unwrap();
                        }
                        if s.over {
                            return;
                        }
                        seen = s.round;
                        let task = s.task;
                        drop(s);
                        let start = COUNT_TIME.load(Ordering::Relaxed).then(thread_time);
                        let fine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.into_iter().for_each(|t| shared.work(t)))).is_ok();
                        if let Some(start) = start {
                            HELPER_TIME.fetch_add(thread_time() - start, Ordering::Relaxed);
                        }
                        let mut s = shared.state.lock().unwrap();
                        s.panicked |= !fine;
                        s.busy -= 1;
                        if s.busy == 0 {
                            shared.end.notify_one();
                        }
                    }
                })
            })
            .collect();
        Pool { shared, threads }
    }
    pub fn helpers(&self) -> usize {
        self.threads.len()
    }
    /// Calls `f` once for each number below `count`, on this thread and the helpers, and waits for all.
    pub fn run<F: Fn(usize) + Sync>(&self, count: usize, f: &F) {
        unsafe fn call<F: Fn(usize)>(data: *const (), i: usize) {
            // SAFETY: `data` is the `f` of the `run` that waits for this call.
            unsafe { (*data.cast::<F>())(i) }
        }
        let task = Task { call: call::<F>, data: std::ptr::from_ref(f).cast(), count };
        {
            let mut s = self.shared.state.lock().unwrap();
            self.shared.next.store(0, Ordering::Relaxed);
            s.task = Some(task);
            s.round += 1;
            s.busy = self.threads.len();
        }
        self.shared.begin.notify_all();
        // The helpers must be done before `f` goes away, also when it panics here.
        let mine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.shared.work(task)));
        let mut s = self.shared.state.lock().unwrap();
        while s.busy > 0 {
            s = self.shared.end.wait(s).unwrap();
        }
        s.task = None;
        let panicked = std::mem::take(&mut s.panicked);
        drop(s);
        if let Err(e) = mine {
            std::panic::resume_unwind(e);
        }
        assert!(!panicked, "a slice thread panicked");
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        if let Ok(mut s) = self.shared.state.lock() {
            s.over = true;
        }
        self.shared.begin.notify_all();
        self.threads.drain(..).for_each(|t| drop(t.join()));
    }
}
