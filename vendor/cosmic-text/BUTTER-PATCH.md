# cosmic-text 0.19.0, patched for Butter

An unmodified copy of [cosmic-text](https://crates.io/crates/cosmic-text)
0.19.0 (MIT or Apache-2.0, see `LICENSE-MIT` and `LICENSE-APACHE`), with one
change, used through `[patch.crates-io]` in the workspace `Cargo.toml`. The
`fonts` and `sample` folders are left out; the tests that use them need an
upstream checkout.

The change, all in `src/font/system.rs` and marked "Butter patch": font
matching reads each face's variable weight axis (`wght` in `fvar`) once
(`WeightAxes`) instead of opening the face's file every time. Matching
compares the requested weight with every face in the database, and upstream
opened every face whose weight differs to look for that axis, at the first
use of each family and weight: about 15 ms with 3,000 system fonts, three
times before Butter's first frame and again whenever a new weight first
appears on screen. The ranges of faces loaded from files are read on a
thread started with the font system, from the table directory and the
`fvar` table only (a few small reads per file); faces added later are read
on first use through the database, as before. Results are the same as
upstream's.

To upgrade: copy the new release over this folder (without `fonts` and
`sample`), reapply the change if upstream hasn't made one like it, and
update the version in the workspace `Cargo.toml`.
