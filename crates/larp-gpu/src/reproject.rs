//! The camera's turn that the mouse has given the title and a picture does not show yet: what a picture is to be
//! warped by before it is shown.
//!
//! The mouse look hook (`larp_hle::mousehook`) adds the mouse's motion to the title's camera as radians, and says
//! how far it has turned the camera in all and what still waits for the title to take ([`Look`], through
//! [`set_look_source`]). Each frame's camera carries the turn that had been given when its tick ended
//! ([`crate::dlssfg::Camera::turned`]). The difference is the turn a picture of that frame lacks ([`pending`]).
//!
//! [`meter`] checks that premise against the cameras themselves.

use std::sync::OnceLock;

pub(crate) mod meter;

/// A turn of the camera in radians: its heading, which grows counter-clockwise seen from above (the world's third
/// axis points up), then its pitch, which grows upward.
pub type Turn = [f64; 2];

/// The mouse's turn of the camera at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// All the turn the title has been given since the start.
    pub turned: Turn,
    /// The turn of the motion the title has not taken yet.
    pub waiting: Turn,
    /// Whether the mouse turns the camera now (not in a menu, on the map or with the weapon wheel open).
    pub is_live: bool,
}

static LOOK_SOURCE: OnceLock<fn() -> Option<Look>> = OnceLock::new();

/// Sets what reads the mouse's turn of the camera; it answers `None` where the mouse does not turn the camera
/// itself. Without one no frame's turn is checked.
pub fn set_look_source(source: fn() -> Option<Look>) {
    let _ = LOOK_SOURCE.set(source);
}

/// Whether [`set_look_source`] was called.
pub(crate) fn has_look_source() -> bool {
    LOOK_SOURCE.get().is_some()
}

/// The mouse's turn of the camera now.
pub fn look() -> Option<Look> {
    LOOK_SOURCE.get().and_then(|read| read())
}

/// The turn a picture lacks whose frame had `frame_turned` given: none while the mouse does not turn the camera.
pub fn pending(look: &Look, frame_turned: Turn) -> Turn {
    if !look.is_live {
        return [0.0, 0.0];
    }
    [0, 1].map(|axis| look.turned[axis] - frame_turned[axis] + look.waiting[axis])
}

/// The heading and pitch of a camera that looks along `forward` in the world.
pub(crate) fn facing(forward: [f32; 3]) -> Turn {
    let [east, north, up] = forward.map(f64::from);
    [north.atan2(east), up.atan2(east.hypot(north))]
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

    use super::{Look, facing, pending};

    fn close(found: f64, expected: f64) -> bool {
        (found - expected).abs() < 1e-9
    }

    #[test]
    fn a_picture_lacks_what_was_given_since_its_frame_and_what_waits() {
        let look = Look {
            turned: [0.50, -0.20],
            waiting: [0.03, 0.01],
            is_live: true,
        };
        let lacks = pending(&look, [0.42, -0.25]);
        assert!(close(lacks[0], 0.11), "heading: {lacks:?}");
        assert!(close(lacks[1], 0.06), "pitch: {lacks:?}");
    }

    #[test]
    fn nothing_is_pending_while_the_mouse_does_not_turn_the_camera() {
        let look = Look {
            turned: [0.50, -0.20],
            waiting: [0.03, 0.01],
            is_live: false,
        };
        assert_eq!(pending(&look, [0.42, -0.25]), [0.0, 0.0]);
    }

    #[test]
    fn heading_grows_counter_clockwise_from_above_and_pitch_upward() {
        // Along the first axis, then turned a quarter counter-clockwise onto the second.
        assert!(close(facing([1.0, 0.0, 0.0])[0], 0.0));
        assert!(close(facing([0.0, 1.0, 0.0])[0], FRAC_PI_2));
        // Level, then halfway up.
        assert!(close(facing([1.0, 0.0, 0.0])[1], 0.0));
        let halfway = std::f32::consts::FRAC_1_SQRT_2;
        assert!((facing([halfway, 0.0, halfway])[1] - FRAC_PI_4).abs() < 1e-6);
    }
}
