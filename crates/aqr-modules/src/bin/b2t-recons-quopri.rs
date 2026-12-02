//! `b2t-recons-quopri` (aqr-b2t), a part module.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_b2t::quopri::module::plan`)
aqr_modules::part! {
    fn apply(params_len, in0_len, in1_len, in2_len, size)
        windows(
            Input 0 = aqr_b2t::quopri::module::WINDOW,
            Input 1 = aqr_b2t::quopri::module::WINDOW,
            Input 2 = aqr_b2t::quopri::module::WINDOW,
            Output 0 = aqr_b2t::quopri::module::WINDOW,
        )
    {
        aqr_b2t::quopri::module::decode_part(params_len, in0_len, in1_len, in2_len, size)
    }
}
