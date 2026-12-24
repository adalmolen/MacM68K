//! Runs the machine on its own thread, so that sound does not wait for the
//! window. The window thread locks the machine for a moment per frame to
//! pass on input and to fetch the picture.

use crate::dev::VIA_HZ;
use crate::mac::Mac;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

/// Emulated time per step; the lock can be handed over between steps.
const STEP: u64 = VIA_HZ / 2000;
/// A longer pause (sleeping computer) is not made up for.
const MAX_DEBT: f64 = VIA_HZ as f64 * 0.06;

struct Shared {
    machine: Mutex<Option<Mac>>,
    /// The window thread wants the machine.
    wanted: AtomicBool,
    quit: AtomicBool,
    volume: AtomicU32,
}

pub struct Runner {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Runner {
    /// `play` receives interleaved stereo samples.
    pub fn start(play: impl Fn(&[f32]) + Send + 'static) -> Runner {
        let shared = Arc::new(Shared {
            machine: Mutex::new(None),
            wanted: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new().name("machine".into()).spawn(move || run(&s, play)).ok();
        Runner { shared, thread }
    }

    /// The machine; it stands still until the guard is dropped.
    pub fn machine(&self) -> MutexGuard<'_, Option<Mac>> {
        self.shared.wanted.store(true, Relaxed);
        let g = self.shared.machine.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.wanted.store(false, Relaxed);
        g
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store(v.to_bits(), Relaxed);
    }

    /// False when the machine thread ended by itself (a bug).
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.shared.quit.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(s: &Shared, play: impl Fn(&[f32])) {
    let mut last = Instant::now();
    // Real time not yet emulated, in VIA ticks.
    let mut debt = 0.0;
    let mut sound: Vec<f32> = vec![];
    while !s.quit.load(Relaxed) {
        while s.wanted.load(Relaxed) {
            sleep(Duration::from_micros(50));
        }
        let mut guard = s.machine.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        debt = (debt + (now - last).as_secs_f64() * VIA_HZ as f64).min(MAX_DEBT);
        last = now;
        if let Some(m) = guard.as_mut() {
            let volume = f32::from_bits(s.volume.load(Relaxed)) / 32768.0;
            while debt >= STEP as f64 && !s.wanted.load(Relaxed) && sound.len() < 1000 {
                m.run(STEP);
                debt -= STEP as f64;
                sound.extend(m.cpu.bus.audio.drain(..).flatten().map(|v| v as f32 * volume));
            }
        } else {
            debt = 0.0;
        }
        drop(guard);
        if !sound.is_empty() {
            play(&sound);
            sound.clear();
        }
        if debt < STEP as f64 {
            sleep(Duration::from_millis(1));
        }
    }
}
