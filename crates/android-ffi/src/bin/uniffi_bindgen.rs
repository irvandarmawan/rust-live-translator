//! Biner CLI UniFFI (versi mengikuti dependensi `uniffi` crate `android-ffi`).
//!
//! crates.io tidak menyediakan biner `uniffi-bindgen` siap instal untuk
//! UniFFI 0.28, jadi biner ini dibungkus di dalam workspace agar versinya
//! selalu sama persis dengan runtime UniFFI yang tertanam di `.so`.
//!
//! Contoh pakai (dari root workspace):
//!
//! ```bash
//! cargo run -p android-ffi --features cli --bin uniffi-bindgen -- generate \
//!   --library android/app/src/main/jniLibs/arm64-v8a/libandroid_ffi.so \
//!   --language kotlin \
//!   --out-dir android/app/src/main/java
//! ```

fn main() {
    uniffi::uniffi_bindgen_main();
}
