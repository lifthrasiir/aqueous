//! `bcj-armthumb` (aqr-bcj), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_bcj::formula`'s `memory_part`)
aqr_modules::bcj_bra!(aqr_bcj::bra::Arch::ArmThumb);
