fn main() {
    // MinGW auto-exports every dependency symbol from the empty desktop DLL, exceeding PE's ordinal limit.
    if std::env::var("TARGET").is_ok_and(|target| target.ends_with("windows-gnu")) {
        println!("cargo:rustc-cdylib-link-arg=-Wl,--exclude-all-symbols");
    }
    tauri_build::build()
}
