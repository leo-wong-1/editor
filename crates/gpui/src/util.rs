use std::hash::BuildHasher;
use std::hash::Hasher;
use std::ops::AddAssign;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;

/// Blocks the current thread until the given future completes.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    crate::executor::block(std::pin::pin!(future), None).expect("block without deadline always completes")
}

/// A helper trait for building complex objects with imperative conditionals in a fluent style.
pub trait FluentBuilder {
    /// Imperatively modify self with the given closure.
    fn map<U>(self, f: impl FnOnce(Self) -> U) -> U
    where
        Self: Sized,
    {
        f(self)
    }

    /// Conditionally modify self with the given closure.
    fn when(self, condition: bool, then: impl FnOnce(Self) -> Self) -> Self
    where
        Self: Sized,
    {
        self.map(|this| if condition { then(this) } else { this })
    }

    /// Conditionally modify self with the given closure.
    fn when_else(self, condition: bool, then: impl FnOnce(Self) -> Self, else_fn: impl FnOnce(Self) -> Self) -> Self
    where
        Self: Sized,
    {
        self.map(|this| if condition { then(this) } else { else_fn(this) })
    }

    /// Conditionally unwrap and modify self with the given closure, if the given option is Some.
    fn when_some<T>(self, option: Option<T>, then: impl FnOnce(Self, T) -> Self) -> Self
    where
        Self: Sized,
    {
        self.map(|this| if let Some(value) = option { then(this, value) } else { this })
    }
}

/// Increment the given atomic counter if it is not zero.
/// Return the new value of the counter.
pub(crate) fn atomic_incr_if_not_zero(counter: &AtomicUsize) -> usize {
    let mut loaded = counter.load(SeqCst);
    loop {
        if loaded == 0 {
            return 0;
        }
        match counter.compare_exchange_weak(loaded, loaded + 1, SeqCst, SeqCst) {
            Ok(x) => return x + 1,
            Err(actual) => loaded = actual,
        }
    }
}

/// Rounds to the nearest integer with 0.5 ties toward zero.
#[inline]
pub(crate) fn round_half_toward_zero(value: f32) -> f32 {
    (value.abs() - 0.5).ceil().copysign(value)
}

#[inline]
pub(crate) fn round_to_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    round_half_toward_zero(logical * scale_factor)
}

#[inline]
pub(crate) fn round_stroke_to_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    if logical == 0.0 { 0.0 } else { round_to_device_pixel(logical.max(0.0), scale_factor).max(1.0) }
}

#[inline]
pub(crate) fn ceil_to_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    (logical * scale_factor).ceil()
}

pub fn post_inc<T: From<u8> + AddAssign<T> + Copy>(value: &mut T) -> T {
    let prev = *value;
    *value += T::from(1);
    prev
}

/// The bits of `value` with the sign of zero dropped, so a hash built on them agrees with
/// `f32` equality, where `0.0 == -0.0`.
pub fn canonical_float_bits(value: f32) -> u32 {
    // `-0.0 + 0.0` is `0.0`; every other value is unchanged.
    (value + 0.0).to_bits()
}

pub struct Deferred<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Deferred<F> {
    /// Drop without running the deferred function.
    pub fn abort(mut self) {
        self.0.take();
    }
}

impl<F: FnOnce()> Drop for Deferred<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Run the given function when the returned value is dropped (unless it's cancelled).
#[must_use]
pub const fn defer<F: FnOnce()>(f: F) -> Deferred<F> {
    Deferred(Some(f))
}

#[derive(Default, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TypeIdHashBuilder;

impl BuildHasher for TypeIdHashBuilder {
    type Hasher = TypeIdHasher;

    fn build_hasher(&self) -> Self::Hasher {
        TypeIdHasher::default()
    }
}

#[derive(Default, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TypeIdHasher {
    value: u64,
}

impl Hasher for TypeIdHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // TypeId should only hash its first 8 bytes
        if let Some(&array) = bytes.first_chunk::<8>() {
            self.value = u64::from_le_bytes(array);
        } else {
            log::error!("expected a 64-bit value, did you use this hasher with something other than a TypeId?");
        }
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.value
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;
    use std::cell::Cell;

    use super::*;

    #[test]
    fn post_inc_returns_the_previous_value() {
        let mut value = 7_u32;
        assert_eq!(post_inc(&mut value), 7);
        assert_eq!(value, 8);
    }

    #[test]
    fn canonical_float_bits_drops_only_the_sign_of_zero() {
        assert_eq!(canonical_float_bits(-0.0), 0.0_f32.to_bits());
        assert_eq!(canonical_float_bits(0.0), 0.0_f32.to_bits());
        for value in [1.5_f32, -1.5, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(canonical_float_bits(value), value.to_bits());
        }
    }

    #[test]
    fn defer_runs_on_drop_unless_aborted() {
        let ran = Cell::new(0);
        drop(defer(|| ran.set(ran.get() + 1)));
        assert_eq!(ran.get(), 1);
        defer(|| ran.set(ran.get() + 1)).abort();
        assert_eq!(ran.get(), 1);
    }

    #[test]
    fn type_id_hasher_distinguishes_type_ids() {
        assert_ne!(TypeIdHashBuilder.hash_one(TypeId::of::<u8>()), TypeIdHashBuilder.hash_one(TypeId::of::<u16>()));
        assert_eq!(TypeIdHashBuilder.hash_one(TypeId::of::<u8>()), TypeIdHashBuilder.hash_one(TypeId::of::<u8>()));
    }
}
