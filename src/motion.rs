//! Motion is sampled by the native UI, never by a background render loop.

#[repr(C)]
struct StripLayout {
    first: i32,
    shown: i32,
    width: f32,
}
const _: () = assert!(size_of::<StripLayout>() == 12 && align_of::<StripLayout>() == 4);

// SAFETY: private C ABI shared with shell.cpp. Scalar inputs, value result,
// no borrowed storage, no callbacks and no dependence on the browser state.
#[unsafe(no_mangle)]
extern "C" fn vh_strip_layout(room: f32, count: i32, active: i32) -> StripLayout {
    // Each of the 128 tabs can have a separate group header.
    let count = count.clamp(0, 256);
    let room = room.max(112.);
    let usable = if room < 78. * count as f32 {
        room - 50.
    } else {
        room
    };
    let shown = ((usable / 78.) as i32).clamp(1, 128).min(count);
    let first = (active.clamp(0, count) + 1 - shown).clamp(0, count - shown);
    StripLayout {
        first,
        shown,
        width: (usable / shown.max(1) as f32).min(170.),
    }
}

// SAFETY: unique native symbol, valid for any pair of integer inputs.
// Start moving immediately, accelerate briefly and settle at zero velocity.
#[unsafe(no_mangle)]
extern "C" fn vh_ease(elapsed: u64, duration: u32) -> f32 {
    if elapsed >= u64::from(duration) {
        return 1.;
    }
    let t = elapsed as f32 / duration as f32;
    let r = 1. - t;
    (1. - r * r * r * (1. + 2. * t)).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_not_frame_count_controls_motion() {
        for duration in [105, 120, 145, 160, 190] {
            assert_eq!(vh_ease(0, duration), 0.);
            let mut last = 0.;
            for ms in 1..duration {
                let t = vh_ease(u64::from(ms), duration);
                assert!(t >= last && t <= 1.);
                last = t;
            }
            assert!(vh_ease(u64::from(duration / 2), duration) > 0.65);
            assert_eq!(vh_ease(u64::from(duration), duration), 1.);
            assert_eq!(vh_ease(u64::MAX, duration), 1.);
        }
        assert_eq!(vh_ease(0, 0), 1.);
    }

    #[test]
    fn selected_slot_fits_even_with_overflow_and_fractional_dpi() {
        for room in [112., 218.5, 397.75, 569., 1420., 3700.] {
            for count in 1..=128 {
                for active in [0, count / 2, count - 1] {
                    let s = vh_strip_layout(room, count, active);
                    assert!((s.first..s.first + s.shown).contains(&active));
                    assert!(s.first >= 0 && s.first + s.shown <= count);
                    assert!(s.width >= 60. && s.width <= 170.);
                    let list = if s.shown < count { 50. } else { 0. };
                    assert!(s.width * s.shown as f32 + list <= room + 0.001);
                }
            }
        }
    }
}
