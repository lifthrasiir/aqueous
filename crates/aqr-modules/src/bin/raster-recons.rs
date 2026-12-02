//! `raster-recons` (aqr-raw).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_raw::module::raster::plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1], |p, _, i, len| aqr_raw::module::raster::decode(p, i, len, 1));
