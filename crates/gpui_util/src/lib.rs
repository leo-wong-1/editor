use std::ffi::OsStr;
use std::hash::BuildHasher;
use std::hash::Hasher;
use std::ops::AddAssign;
use std::process::Command;

pub fn new_std_command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

#[inline]
pub const fn is_utf8_char_boundary(u8: u8) -> bool {
    // This is bit magic equivalent to: b < 128 || b >= 192
    u8.cast_signed() >= -0x40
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
    use super::*;

    #[test]
    fn canonical_float_bits_drops_only_the_sign_of_zero() {
        assert_eq!(canonical_float_bits(-0.0), 0.0_f32.to_bits());
        assert_eq!(canonical_float_bits(0.0), 0.0_f32.to_bits());
        for value in [1.5_f32, -1.5, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(canonical_float_bits(value), value.to_bits());
        }
    }
}
