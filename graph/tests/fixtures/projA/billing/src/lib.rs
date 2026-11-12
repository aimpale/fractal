pub mod charge_mod {
    /// Charge a customer (amount in kopecks).
    pub fn charge(amount: u64) -> u64 {
        amount
    }
}

pub use charge_mod::charge as charge_now;

pub struct Card;

impl Card {
    pub fn charge(&self) -> u64 {
        0
    }
}

#[macro_export]
macro_rules! bill {
    ($e:expr) => {
        $crate::charge_mod::charge($e)
    };
}
