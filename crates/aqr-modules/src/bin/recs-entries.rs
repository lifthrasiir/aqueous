//! `recs-entries` (aqr-infer-recs).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_infer_recs::module`'s)
aqr_modules::whole!(inputs [heads: 0, tails: 1], |p, _, i, len| aqr_infer_recs::module::decode_entries(p, i, len));
