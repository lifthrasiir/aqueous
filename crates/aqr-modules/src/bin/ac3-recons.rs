//! `ac3-recons` (aqr-ac3), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_ac3::module::plan`)
aqr_modules::part! {
    fn apply(params_len, in0_len, size)
        windows(
            Input 0 = aqr_ac3::module::WINDOW,
            Output 0 = aqr_ac3::module::WINDOW,
        )
    {
        aqr_ac3::module::decode_part(params_len, in0_len, size)
    }
}
