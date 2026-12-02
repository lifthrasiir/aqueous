//! `jpeg-lossless-recons` (aqr-jpeg), a part module: its inputs taken and the file put out in
//! order, the bands of a big stream decoded as tasks (the output is the same whatever the number).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_jpeg::lpart::plan`)
aqr_modules::part! {
    slots aqr_jpeg::lpart::THREADS as u32,
    fn apply(params_len, in0_len, in1_len, in2_len, in3_len, size)
        windows(
            Input 0 = aqr_jpeg::lpart::WINDOW,
            Input 1 = aqr_jpeg::lpart::WINDOW,
            Input 2 = aqr_jpeg::lpart::WINDOW,
            Input 3 = aqr_jpeg::lpart::WINDOW,
            Output 0 = aqr_jpeg::lpart::WINDOW,
        )
    {
        aqr_jpeg::lpart::decode_part(params_len, [in0_len, in1_len, in2_len, in3_len], size)
    }
}
