include!(concat!(env!("OUT_DIR"), "/gen.rs"));

pub fn monthly() -> u64 {
    billing::charge_mod::charge(1)
}

#[cfg(feature = "legacy")]
pub fn legacy_total() -> u64 {
    billing::charge_mod::charge(3)
}
