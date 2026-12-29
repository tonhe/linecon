//! Every key on a curve shares that curve's arithmetic context. Two threads working on
//! the same curve must each get the right answer, which needs vendor/patches applied.

// Links PuTTY in.
use linecon_putty_sys as _;
use std::ffi::{c_char, c_uint};
use std::sync::Barrier;

#[repr(C)]
struct MpInt {
    _opaque: [u8; 0],
}
#[repr(C)]
struct MontyContext {
    _opaque: [u8; 0],
}

extern "C" {
    fn mp_from_hex(hex: *const c_char) -> *mut MpInt;
    fn mp_cmp_eq(a: *mut MpInt, b: *mut MpInt) -> c_uint;
    fn mp_free(x: *mut MpInt);
    fn monty_new(modulus: *mut MpInt) -> *mut MontyContext;
    fn monty_free(mc: *mut MontyContext);
    fn monty_import(mc: *mut MontyContext, x: *mut MpInt) -> *mut MpInt;
    fn monty_export(mc: *mut MontyContext, x: *mut MpInt) -> *mut MpInt;
    fn monty_pow(mc: *mut MontyContext, base: *mut MpInt, exponent: *mut MpInt) -> *mut MpInt;
}

/// Lets the threads share the context, as PuTTY's per-curve statics do.
#[derive(Clone, Copy)]
struct Shared(*mut MontyContext);
// SAFETY: that this holds is what the test checks.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    /// base^exponent through this context.
    fn pow(&self, base: &std::ffi::CStr, exponent: &std::ffi::CStr) -> *mut MpInt {
        // SAFETY: the context outlives the call, and each number is freed once.
        unsafe {
            let base = mp_from_hex(base.as_ptr());
            let exponent = mp_from_hex(exponent.as_ptr());
            let imported = monty_import(self.0, base);
            let power = monty_pow(self.0, imported, exponent);
            let out = monty_export(self.0, power);
            for x in [base, exponent, imported, power] {
                mp_free(x);
            }
            out
        }
    }
}

#[test]
fn two_threads_on_one_curve_both_get_the_right_answer() {
    const THREADS: usize = 4;
    const ROUNDS: usize = 500;
    // The prime Ed25519 works in.
    let prime = c"7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed";
    let exponent = c"52036cee2b6ffe738cc740797779e89800700a4d4141d8ab75eb4dca135978a3";
    let bases = [
        c"9",
        c"216936d3cd6e53fec0a4e231fdd6dc5c",
        c"5a5a5a5a5a",
        c"1234567",
    ];

    // SAFETY: each number and context is made here and freed once, after the threads end.
    unsafe {
        let modulus = mp_from_hex(prime.as_ptr());
        let shared = Shared(monty_new(modulus));
        let start = Barrier::new(THREADS);
        let wrong: usize = std::thread::scope(|scope| {
            let threads: Vec<_> = bases
                .iter()
                .map(|base| {
                    let start = &start;
                    scope.spawn(move || {
                        let own_modulus = mp_from_hex(prime.as_ptr());
                        let own = Shared(monty_new(own_modulus));
                        let want = own.pow(base, exponent);
                        start.wait();
                        let mut wrong = 0;
                        for _ in 0..ROUNDS {
                            let got = shared.pow(base, exponent);
                            wrong += usize::from(mp_cmp_eq(got, want) == 0);
                            mp_free(got);
                        }
                        mp_free(want);
                        monty_free(own.0);
                        mp_free(own_modulus);
                        wrong
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).sum()
        });
        monty_free(shared.0);
        mp_free(modulus);
        assert_eq!(
            wrong,
            0,
            "wrong results out of {} while threads shared a curve",
            THREADS * ROUNDS
        );
    }
}
