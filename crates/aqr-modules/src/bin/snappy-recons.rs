//! `snappy-recons` (aqr-snappy), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_snappy::module::plan`)
aqr_modules::part! {
    fn apply(params_len, in0_len, size)
        windows(
            Input 0 = aqr_snappy::module::WINDOW,
            Output 0 = aqr_snappy::module::WINDOW,
        )
    {
        aqr_snappy::module::decode_part(params_len, in0_len, size)
    }
}
