// Same function name as billing::charge_mod::charge, but a different crate.
pub fn charge(amount: u64) -> u64 {
    amount + 1
}
