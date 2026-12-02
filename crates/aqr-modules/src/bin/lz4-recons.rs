//! `lz4-recons` (aqr-lz4), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_lz4::part::plan`)
aqr_modules::part! {
    fn apply(params_len, in0_len, size)
        windows(
            Input 0 = aqr_lz4::part::WINDOW,
            Output 0 = aqr_lz4::part::WINDOW,
        )
    {
        aqr_lz4::part::decode_part(params_len, in0_len, size)
    }
}
