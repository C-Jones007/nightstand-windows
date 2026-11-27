//! A value others can watch (like the phone's StateFlow / the C# Prop). Listeners run on the
//! thread that changed the value: UI code must hop to the UI thread itself.

use std::sync::{Arc, Mutex};

type Listener<T> = Box<dyn Fn(&T) + Send + Sync>;

pub struct Prop<T> {
    value: Mutex<T>,
    listeners: Mutex<Vec<Arc<Listener<T>>>>,
}

impl<T: Clone + PartialEq + Send + 'static> Prop<T> {
    pub fn new(v: T) -> Self {
        Prop { value: Mutex::new(v), listeners: Mutex::new(vec![]) }
    }

    pub fn get(&self) -> T {
        self.value.lock().unwrap().clone()
    }

    /// Reads the value without copying it.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.value.lock().unwrap())
    }

    pub fn set(&self, v: T) {
        {
            let mut cur = self.value.lock().unwrap();
            if *cur == v {
                return;
            }
            *cur = v.clone();
        }
        let ls: Vec<_> = self.listeners.lock().unwrap().clone();
        for l in ls {
            l(&v);
        }
    }

    /// Calls f on every change.
    pub fn on_change(&self, f: impl Fn(&T) + Send + Sync + 'static) {
        self.listeners.lock().unwrap().push(Arc::new(Box::new(f)));
    }

    /// Calls f now and on every change.
    pub fn watch(&self, f: impl Fn(&T) + Send + Sync + 'static) {
        f(&self.get());
        self.on_change(f);
    }
}
