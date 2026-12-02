//! `ogg-recons` (aqr-ogg).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_ogg::plan::decode`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_ogg::module::decode(p, i, len));
