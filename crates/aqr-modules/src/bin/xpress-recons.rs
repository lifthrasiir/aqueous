//! `xpress-recons` (aqr-xpress).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_xpress::plan::decode`)
aqr_modules::whole!(inputs [in0: 0, in1: 1, in2: 2, in3: 3], |p, _, i, len| aqr_xpress::module::decode(p, i, len, 1));
