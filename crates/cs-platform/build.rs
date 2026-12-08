fn main() {
    if let Ok(target) = std::env::var("TARGET") {
        println!("cargo::rustc-env=CS_PLATFORM_BUILD_TARGET={target}");
    }
}
