//! Emits the linker flags a Node.js addon needs, when building one.

fn main() {
    #[cfg(feature = "node")]
    napi_build::setup();
}
