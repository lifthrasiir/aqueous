//! `prores-recons` (aqr-prores), a part module whose gang of tasks (one for each stripe) the
//! instance feeds a frame at a time and takes the stripes' slices from.

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_prores::module::plan`)
// (one gang class: its tasks start together, and wait for each other)
aqr_modules::part! {
    gang,
    fn apply(params_len, in0_len, in1_len, in2_len, size)
        windows(
            Input 0 = aqr_prores::module::WINDOW,
            Input 1 = aqr_prores::module::WINDOW,
            Input 2 = aqr_prores::module::WINDOW,
            Output 0 = aqr_prores::module::WINDOW,
        )
    {
        aqr_prores::module::decode_part(params_len, [in0_len, in1_len, in2_len], size)
    }
}
