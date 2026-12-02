//! `bvx-recons` (aqr-bvx).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_bvx::module::plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_bvx::module::decode(p, i, len, 1));
