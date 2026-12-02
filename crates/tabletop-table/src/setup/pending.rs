//! Setting a game up on a background thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use tabletop_core::NetGame;
use tabletop_net::host::Hold;

use super::SetupResult;

/// What the setup thread sees of the front end: cancelling, starting early, progress.
#[derive(Debug)]
pub struct SetupCtx {
    cancelled: Arc<AtomicBool>,
    start_now: Arc<AtomicBool>,
    progress: Sender<String>,
}

impl SetupCtx {
    /// Whether the front end gave up.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Whether to keep waiting for returning players.
    #[must_use]
    pub fn hold(&self) -> Hold {
        if self.is_cancelled() {
            Hold::Cancel
        } else if self.start_now.load(Ordering::Relaxed) {
            Hold::Start
        } else {
            Hold::Wait
        }
    }

    /// Tell the front end how setting up goes.
    pub fn say(&self, text: String) {
        // Nobody listening is fine.
        let _ = self.progress.send(text);
    }
}

/// A game being set up on a background thread, so the front end stays responsive and can
/// cancel (for example while waiting for players). Dropping it cancels.
#[derive(Debug)]
pub struct Pending<G: NetGame> {
    progress: Receiver<String>,
    result: Receiver<SetupResult<G>>,
    cancelled: Arc<AtomicBool>,
    start_now: Arc<AtomicBool>,
}

impl<G: NetGame> Pending<G> {
    /// Run `setup` on a background thread.
    pub fn spawn(setup: impl FnOnce(&SetupCtx) -> SetupResult<G> + Send + 'static) -> Self {
        let (progress_tx, progress) = mpsc::channel();
        let (result_tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let start_now = Arc::new(AtomicBool::new(false));
        let context = SetupCtx {
            cancelled: Arc::clone(&cancelled),
            start_now: Arc::clone(&start_now),
            progress: progress_tx,
        };
        thread::spawn(move || {
            // If the front end gave up, the table is dropped here, ending the game.
            let _ = result_tx.send(setup(&context));
        });
        Self {
            progress,
            result,
            cancelled,
            start_now,
        }
    }

    /// The next progress message, if any.
    #[must_use]
    pub fn progress(&self) -> Option<String> {
        self.progress.try_recv().ok()
    }

    /// The outcome, once setup has finished: `Some(Ok(None))` means it was cancelled.
    #[must_use]
    pub fn poll(&self) -> Option<SetupResult<G>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("game setup failed".to_owned())),
        }
    }

    /// Start without the players still missing (the computer plays for them).
    pub fn start_now(&self) {
        self.start_now.store(true, Ordering::Relaxed);
    }

    /// Give up. A game that still gets set up is ended right away.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl<G: NetGame> Drop for Pending<G> {
    fn drop(&mut self) {
        self.cancel();
    }
}
