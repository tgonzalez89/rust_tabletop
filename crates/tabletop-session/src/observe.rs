//! Observing a seat without controlling it.

use std::sync::mpsc::{self, Receiver};
use std::thread;

use tabletop_core::Game;

use crate::{SeatHandle, Update};

/// Split a seat's update stream in two: the returned handle still controls the seat (give it
/// to an AI or a network bridge), and the receiver gets a copy of every update (give it to a UI
/// that only displays the game).
///
/// The controller keeps working if the observer is dropped.
pub fn tee<G: Game>(handle: SeatHandle<G>) -> (SeatHandle<G>, Receiver<Update<G>>) {
    let (seat, updates, actions) = handle.into_parts();
    let (controller_tx, controller_rx) = mpsc::channel();
    let (observer_tx, observer_rx) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(update) = updates.recv() {
            // The observer is optional; ignore it once it is gone.
            let _ = observer_tx.send(update.clone());
            if controller_tx.send(update).is_err() {
                break;
            }
        }
    });
    (SeatHandle::new(seat, controller_rx, actions), observer_rx)
}
