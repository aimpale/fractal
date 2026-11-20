# Captured G3 protocol fixtures (not a live run)

Two small, anonymized envelopes captured from the real `fgraph impact --json` producer.
They exist so `host::tests::work_start_uses_the_real_fgraph_fragment_before_and_after_a_source_change`
is self-sufficient in a clean source checkout (no `../evidence/**` from a developer tree).
**They are recorded protocol bytes, not a new live fgraph run**; the live producer path is
verified separately by the dependencies consumer test (`real_fgraph_source_change_is_not_a_related_work`,
run with a real `FGRAPH_BIN`) and was checked by Root on the packaged candidate.

- `envelope-before.json` — `src/a.rs` = `pub fn alpha() -> u32 { 1 }`, `fragment`: `coverage=known`,
  `freshness=FRESH`, `addressed=true`, `usable_as_known=true`, file sha `ca9baf8a…`.
- `envelope-after-change.json` — same path after one byte changed to `2`, `freshness=STALE`,
  `usable_as_known=false`, file sha `a8188d99…`; classifying an old basis against it yields
  `not_causal` reason `other_source` and no `related_works`.

Schema: `fgraph.envelope.v1` with nested `fgraph.fragment.v1` (unchanged). Only absolute dev
paths were anonymized (`root`/`data`/`declared_scope` now `C:\fractal-qa\g3-probe\…`,
lowercase form `c:/fractal-qa/g3-probe/…`); no assertion fields were altered. The files are
read with `trim_start_matches('\u{feff}')` by the test.

Fixture SHA-256 (as committed bytes):
- `envelope-before.json` — `eeec7e196d340f88d7b4aa006da50c5eed29c94cb6c2bc0ddcb9ab271c5af9a9`
- `envelope-after-change.json` — `6a40832527e7acf260b1ad1dd698410c2b6540173f280171a8aa087d8143eae9`
