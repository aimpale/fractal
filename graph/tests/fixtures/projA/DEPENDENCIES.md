# Fixture dependency registry

| ID / source | Dependent surfaces | Owner / trigger | Check and closure condition |
|---|---|---|---|
| D99 — [billing](billing/src/lib.rs) | [app](app/src/main.rs), [report](report/src/lib.rs) | fixture owner / change charge | `cargo test -p report`; contract and consumers agree |
