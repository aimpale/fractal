use std::{env, fs, path::Path};
fn main() {
    let out = env::var("OUT_DIR").unwrap();
    fs::write(
        Path::new(&out).join("gen.rs"),
        "pub fn generated_total() -> u64 { billing::charge_mod::charge(2) }\n",
    )
    .unwrap();
}
