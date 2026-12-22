//! Callbacks for plain Rust objects, without the ceremony of a GObject subclass.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use gtk::prelude::*;

type Slot<T> = (u64, Rc<dyn Fn(&T)>);

/// Something that can be listened to. Clones share the same listeners.
pub struct Signal<T: 'static> {
    slots: Rc<RefCell<(u64, Vec<Slot<T>>)>>,
}

impl<T> Signal<T> {
    pub fn new() -> Self {
        Self { slots: Rc::new(RefCell::new((0, Vec::new()))) }
    }

    /// Calls `f` on every [`emit`](Self::emit) until the returned subscription is dropped.
    pub fn connect(&self, f: impl Fn(&T) + 'static) -> Subscription {
        let id = {
            let mut slots = self.slots.borrow_mut();
            slots.0 += 1;
            let id = slots.0;
            slots.1.push((id, Rc::new(f)));
            id
        };
        let slots = Rc::downgrade(&self.slots);
        Subscription(Some(Box::new(move || {
            if let Some(slots) = slots.upgrade() {
                // The closure is dropped after the borrow ends, because dropping it may run code.
                let mut removed = Vec::new();
                {
                    let mut slots = slots.borrow_mut();
                    let (gone, kept) = slots.1.drain(..).partition(|slot| slot.0 == id);
                    slots.1 = kept;
                    removed.extend::<Vec<Slot<T>>>(gone);
                }
                drop(removed);
            }
        })))
    }

    /// Listeners may connect, disconnect and emit from inside the call.
    pub fn emit(&self, value: &T) {
        let slots: Vec<_> = self.slots.borrow().1.iter().map(|slot| slot.1.clone()).collect();
        for slot in slots {
            slot(value);
        }
    }
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self { slots: self.slots.clone() }
    }
}

impl<T> Default for Signal<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signal({} listeners)", self.slots.borrow().1.len())
    }
}

/// Keeps a listener connected. Dropping it disconnects.
#[must_use = "the listener is disconnected when this is dropped"]
pub struct Subscription(Option<Box<dyn FnOnce()>>);

impl Subscription {
    /// Stays connected for as long as the widget exists.
    pub fn tie(self, widget: &impl IsA<gtk::Widget>) {
        let this = RefCell::new(Some(self));
        widget.connect_destroy(move |_| drop(this.take()));
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(disconnect) = self.0.take() {
            disconnect();
        }
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Subscription")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn stops_after_the_subscription_is_dropped() {
        let signal = Signal::new();
        let sum = Rc::new(Cell::new(0));
        let subscription = signal.connect({
            let sum = sum.clone();
            move |n: &i32| sum.set(sum.get() + n)
        });
        signal.emit(&2);
        drop(subscription);
        signal.emit(&40);
        assert_eq!(sum.get(), 2);
    }

    #[test]
    fn a_listener_may_disconnect_itself() {
        let signal = Signal::<()>::new();
        let held = Rc::new(RefCell::new(None));
        let calls = Rc::new(Cell::new(0));
        *held.borrow_mut() = Some(signal.connect({
            let (held, calls) = (held.clone(), calls.clone());
            move |()| {
                calls.set(calls.get() + 1);
                let own = held.borrow_mut().take();
                drop(own);
            }
        }));
        signal.emit(&());
        signal.emit(&());
        assert_eq!(calls.get(), 1);
    }
}
