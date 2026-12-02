//! `msadpcm-recons` (aqr-msadpcm).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_msadpcm::module::plan`)
aqr_modules::whole!(inputs [in0: 0], |p, _, i, len| aqr_msadpcm::module::decode(p, i, len));
