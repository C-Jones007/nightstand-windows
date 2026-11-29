//! A few background threads that draw the pictures (skins, clock, party), so the window's own
//! thread only shows them and stays free for moving the window, clicks and the mouse. The work
//! also spreads over the CPU's cores instead of piling onto one.

use std::sync::{mpsc, Arc, Mutex, OnceLock};

type Task = Box<dyn FnOnce() + Send>;

fn queue() -> &'static Mutex<mpsc::Sender<Task>> {
    static Q: OnceLock<Mutex<mpsc::Sender<Task>>> = OnceLock::new();
    Q.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Task>();
        let rx = Arc::new(Mutex::new(rx));
        // One core is left for the window and the music.
        let n = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).clamp(2, 6);
        for i in 0..n {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("draw-{i}")).spawn(move || loop {
                let task = match rx.lock().unwrap_or_else(|e| e.into_inner()).recv() {
                    Ok(t) => t,
                    Err(_) => return,
                };
                // A mistake in one picture must not stop the drawing threads.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
            });
        }
        Mutex::new(tx)
    })
}

/// Runs `f` on a drawing thread.
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = queue().lock().unwrap_or_else(|e| e.into_inner()).send(Box::new(f));
}

/// Makes the calling thread give way to the window and other apps (for long background work
/// such as making a picture loop).
pub fn lower_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// One picture being drawn in the background: start it, then pick up the result on a later tick.
pub struct Job<T> {
    rx: Option<mpsc::Receiver<T>>,
}

impl<T> Default for Job<T> {
    fn default() -> Self {
        Job { rx: None }
    }
}

impl<T: Send + 'static> Job<T> {
    /// Still drawing the last one.
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn start(&mut self, f: impl FnOnce() -> T + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        spawn(move || {
            let _ = tx.send(f());
        });
    }

    /// The result, once it is ready.
    pub fn take(&mut self) -> Option<T> {
        match self.rx.as_ref()?.try_recv() {
            Ok(v) => {
                self.rx = None;
                Some(v)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None; // it failed; draw again next time
                None
            }
        }
    }

    /// Forget a picture still being drawn (its result is thrown away).
    pub fn cancel(&mut self) {
        self.rx = None;
    }
}
