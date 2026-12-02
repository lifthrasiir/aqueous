//! `fits-recons-image` (aqr-fits).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_fits::module::image_plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_fits::module::image(p, i, len));
