//! `bcj-delta` (aqr-bcj), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_bcj::formula`'s `memory_part`)
aqr_modules::part! {
    fn apply(params_len, in0_len, size)
        windows(Input 0 = aqr_bcj::module::DELTA_WINDOW, Output 0 = aqr_bcj::module::DELTA_WINDOW)
    {
        aqr_bcj::module::delta_part(params_len, in0_len, size)
    }
}
