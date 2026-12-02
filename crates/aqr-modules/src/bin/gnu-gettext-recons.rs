//! `gnu-gettext-recons` (aqr-gnu-gettext).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_gnu_gettext::module::plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_gnu_gettext::module::decode(p, i, len));
