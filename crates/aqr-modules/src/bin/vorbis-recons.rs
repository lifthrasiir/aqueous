//! `vorbis-recons` (aqr-vorbis).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_vorbis::plan::decode`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_vorbis::module::decode(p, i, len));
