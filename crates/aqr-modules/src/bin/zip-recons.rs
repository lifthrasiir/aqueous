//! `zip-recons` (aqr-zip), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_zip::module::plan`)
aqr_modules::part! {
    fn apply(params_len, in0_len, in1_len, in2_len, in3_len, size)
        windows(
            Input 0 = aqr_zip::module::WINDOW,
            Input 1 = aqr_zip::module::WINDOW,
            Input 2 = aqr_zip::module::WINDOW,
            Input 3 = aqr_zip::module::WINDOW,
            Output 0 = aqr_zip::module::WINDOW,
        )
    {
        aqr_zip::module::decode_part(params_len, in0_len, in1_len, in2_len, in3_len, size)
    }
}
