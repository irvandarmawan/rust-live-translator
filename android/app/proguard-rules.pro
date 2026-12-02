# =============================================================================
# Live Translator — ProGuard/R8 rules
# -----------------------------------------------------------------------------

# JNA + binding UniFFI bergantung pada reflection & simbol native.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }

# Kelas/record yang di-generate UniFFI (paket uniffi.android_ffi).
-keep class uniffi.android_ffi.** { *; }

# Nama method native yang dipanggil JNA tidak boleh di-obfuscate.
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}
