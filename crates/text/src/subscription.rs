use std::mem;
use std::ops::Add;
use std::ops::AddAssign;
use std::ops::Sub;
use std::sync::Arc;
use std::sync::Weak;

use parking_lot::Mutex;

use crate::Edit;
use crate::Patch;

#[derive(Default)]
pub struct Topic<T>(Mutex<Vec<Weak<Mutex<Patch<T>>>>>);

pub struct Subscription<T>(Arc<Mutex<Patch<T>>>);

impl<T, TDelta> Topic<T>
where
    T: 'static + Copy + Ord + Sub<T, Output = TDelta> + Add<TDelta, Output = T> + AddAssign<TDelta> + Default,
    TDelta: Ord + Copy,
{
    pub fn subscribe(&mut self) -> Subscription<T> {
        let subscription = Subscription(Arc::default());
        self.0.get_mut().push(Arc::downgrade(&subscription.0));
        subscription
    }

    pub fn publish(&self, edits: &[Edit<T>]) {
        publish(&mut self.0.lock(), edits);
    }

    pub(crate) fn publish_mut(&mut self, edits: &[Edit<T>]) {
        publish(self.0.get_mut(), edits);
    }
}

impl<T: Default> Subscription<T> {
    pub fn consume(&self) -> Patch<T> {
        mem::take(&mut *self.0.lock())
    }
}

fn publish<T, TDelta>(subscriptions: &mut Vec<Weak<Mutex<Patch<T>>>>, edits: &[Edit<T>])
where
    T: 'static + Copy + Ord + Sub<T, Output = TDelta> + Add<TDelta, Output = T> + AddAssign<TDelta> + Default,
    TDelta: Ord + Copy,
{
    subscriptions.retain(|subscription| {
        if let Some(subscription) = subscription.upgrade() {
            let mut patch = subscription.lock();
            *patch = patch.compose(edits.iter().cloned());
            true
        } else {
            false
        }
    });
}
