//! `bcj-swap4` (aqr-bcj), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_bcj::formula`'s `memory_part`)
aqr_modules::part! {
    fn apply(params_len, in0_len, size)
        windows(Input 0 = aqr_bcj::module::SWAP_WINDOW, Output 0 = aqr_bcj::module::SWAP_WINDOW)
    {
        aqr_bcj::module::swap_part(4, params_len, in0_len, size)
    }
}
