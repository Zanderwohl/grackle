// A dedicated server; the wiring is in `grackle::server::dedicated`.

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    grackle::server::dedicated::run();
}
