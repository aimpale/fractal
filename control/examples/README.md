# Synthetic invoice example

`start` receives `synthetic-invoice-task.txt` as the exact bounded grant and
`synthetic-invoice-extra.txt` as the primary's short continuation instruction.

Deterministic expected arithmetic:

- A: 7 x 19.50 = 136.50
- B: 3 x 42.00 = 126.00
- C: 5 x 8.25 = 41.25
- goods subtotal = 303.75
- 12% goods discount = 36.45
- discounted goods = 267.30
- 8.25% tax on discounted goods = 22.05225 -> 22.05 (half-up to cents)
- shipping = 14.95
- corrected total = 267.30 + 22.05 + 14.95 = **304.30**
- stated total = **314.30**, so the mismatch field is `total`

The runtime proof checks that the worker returns 304.30, that the durable
notification carries the delivery ID, that the primary is observed idle before
the return, and that the primary's later JSON contains both 314.30 and 304.30.
The final Sol/Root acceptance is separate from that candidate check.

Run it from the repository root with the shared Cargo cache:

```powershell
$env:CARGO_TARGET_DIR='C:\Users\admin\fractal\dev\control-runtime\build-cache'
cargo build --release --manifest-path control\Cargo.toml
```

The real run must use a fresh synthetic project and control home under
`C:\Users\admin\fractal\dev\control-runtime`, never live Fractal data.
