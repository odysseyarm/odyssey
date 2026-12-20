//! nRF5340 helpers: the FICR device ID, GPIO wake-up sense, and the `battery_model_inc!` macro
//! that builds an `nrf_fuel_gauge` battery model from the parameters of a `battery_model.inc`.

pub fn device_id() -> [u8; 8] {
    let ficr = embassy_nrf::pac::FICR;
    let low = ficr.info().deviceid(0).read();
    let high = ficr.info().deviceid(1).read();
    let [a, b, c, d] = low.to_le_bytes();
    let [e, f, g, h] = high.to_le_bytes();
    [a, b, c, d, e, f, g, h]
}

pub fn set_pin_sense(
    port: &embassy_nrf::gpio::Port,
    idx: u8,
    sense: embassy_nrf::pac::gpio::vals::Sense,
) {
    use embassy_nrf::pac;
    let n = idx as usize;
    match port {
        embassy_nrf::gpio::Port::Port0 => pac::P0.pin_cnf(n).modify(|w| {
            w.set_dir(pac::gpio::vals::Dir::Input);
            w.set_input(pac::gpio::vals::Input::Connect);
            w.set_pull(pac::gpio::vals::Pull::Pullup);
            w.set_drive(pac::gpio::vals::Drive::S0s1);
            w.set_sense(sense)
        }),
        embassy_nrf::gpio::Port::Port1 => pac::P1.pin_cnf(n).modify(|w| w.set_sense(sense)),
    }
}

#[macro_export]
macro_rules! battery_model_inc {
    (
        .param_1  = { $($p1:expr_2021),* $(,)? },
        .temps    = { $($temps:expr_2021),* $(,)? },
        .param_2  = { $($p2:expr_2021),* $(,)? },
        .param_3  = { $($p3:expr_2021),* $(,)? },
        .param_4  = { $($p4:expr_2021),* $(,)? },
        .param_5  = { $($p5:expr_2021),* $(,)? },
        .param_6  = { $($p6:expr_2021),* $(,)? },
        .param_7  = { $($p7:expr_2021),* $(,)? },
        .param_8  = { $($p8:expr_2021),* $(,)? },
        .param_9  = { $($p9:expr_2021),* $(,)? },
        .param_10 = { $($p10:expr_2021),* $(,)? },
        .param_11 = { $($p11:expr_2021),* $(,)? },
        .param_12 = { $($p12:expr_2021),* $(,)? },
        name: $name:literal,
    ) => {
        mod __battery_model_generated {
            use nrfxlib_sys as sys;

            // Array lengths are fixed by the nrf_fuel_gauge C `battery_model` struct.
            pub static PARAM_1:  [f32; 201] = [ $($p1),* ];
            pub static TEMPS:    [f32;   3] = [ $($temps),* ];
            pub static PARAM_2:  [f32; 122] = [ $($p2),* ];
            pub static PARAM_3:  [f32; 201] = [ $($p3),* ];
            pub static PARAM_4:  [f32; 201] = [ $($p4),* ];
            pub static PARAM_5:  [f32; 201] = [ $($p5),* ];
            pub static PARAM_6:  [f32; 201] = [ $($p6),* ];
            pub static PARAM_7:  [f32; 122] = [ $($p7),* ];
            pub static PARAM_8:  [f32; 122] = [ $($p8),* ];
            pub static PARAM_9:  [f32;   3] = [ $($p9),* ];
            pub static PARAM_10: [f32;   6] = [ $($p10),* ];
            pub static PARAM_11: [f32;   6] = [ $($p11),* ];
            pub static PARAM_12: [f32;   3] = [ $($p12),* ];

            const fn pad_name(s: &str) -> [u8; 64] {
                let bs = s.as_bytes();
                let mut out = [0u8; 64];
                let mut i = 0;
                while i < bs.len() && i < 64 {
                    out[i] = bs[i];
                    i += 1;
                }
                out
            }
            pub static NAME: [u8; 64] = pad_name($name);

            pub static BATTERY_MODEL: sys::battery_model = sys::battery_model {
                param_1: PARAM_1,
                temps:   TEMPS,
                param_2: PARAM_2,
                param_3: PARAM_3,
                param_4: PARAM_4,
                param_5: PARAM_5,
                param_6: PARAM_6,
                param_7: PARAM_7,
                param_8: PARAM_8,
                param_9:  PARAM_9,
                param_10: PARAM_10,
                param_11: PARAM_11,
                param_12: PARAM_12,
                name: NAME,
            };
        }
        pub use __battery_model_generated::BATTERY_MODEL;
    };
}
