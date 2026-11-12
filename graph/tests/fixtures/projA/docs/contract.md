# Billing contract

Amounts are integer kopecks. Implementation: [billing](../billing/src/lib.rs).
Consumers: [report](../report/src/lib.rs). Check: `cargo test -p report`.

`billing::charge_mod::charge` is the canonical entry point.
