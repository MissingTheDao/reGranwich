//! 3D positioning modelled on DirectSound3D: listener and sources, distance models with
//! minimum/maximum distance and rolloff factor, sound cones, doppler, head-relative mode, and
//! HRTF-free stereo panning.
//!
//! Coordinates follow DirectSound's left-handed convention: +x right, +y up, +z forward
//! (listener default orientation front (0,0,1), top (0,1,0)). Units are arbitrary; the
//! listener's `distance_factor` gives metres per unit (used for the speed of sound).
//! Every field maps 1:1 to an IDirectSound3DListener / IDirectSound3DBuffer property (see
//! RETRO_AUDIO.md, "DS3D mapping"); DS3D's deferred-settings mechanism belongs in the COM
//! front end, which then applies the committed values here.

use crate::pan::PanLaw;

pub type Vec3 = [f32; 3];

#[inline]
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
#[inline]
fn len(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}
#[inline]
fn norm(a: Vec3) -> Option<Vec3> {
    let l = len(a);
    if l > 1e-9 { Some([a[0] / l, a[1] / l, a[2] / l]) } else { None }
}

/// Speed of sound in metres per second (DirectSound's value).
pub const SPEED_OF_SOUND: f32 = 343.3;
/// DS3D_DEFAULTMAXDISTANCE.
pub const DEFAULT_MAX_DISTANCE: f32 = 1.0e9;

/// The listener (IDirectSound3DListener).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: Vec3,
    pub velocity: Vec3,
    /// Orientation: front and top vectors (need not be normalised or exactly orthogonal).
    pub front: Vec3,
    pub top: Vec3,
    /// Metres per unit (DS3D distance factor, default 1).
    pub distance_factor: f32,
    /// Global rolloff factor, 0..10 (DS3D rolloff factor, default 1).
    pub rolloff_factor: f32,
    /// Doppler scale, 0..10 (DS3D doppler factor, default 1).
    pub doppler_factor: f32,
}

impl Default for Listener {
    fn default() -> Self {
        Listener {
            position: [0.0; 3],
            velocity: [0.0; 3],
            front: [0.0, 0.0, 1.0],
            top: [0.0, 1.0, 0.0],
            distance_factor: 1.0,
            rolloff_factor: 1.0,
            doppler_factor: 1.0,
        }
    }
}

/// How a source's position is interpreted (DS3DMODE_*).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode3D {
    /// World coordinates.
    #[default]
    Normal,
    /// Coordinates relative to the listener's position and orientation.
    HeadRelative,
    /// No 3D processing: plays centred at full level.
    Disabled,
}

/// Distance attenuation curve.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum DistanceModel {
    /// `min / (min + rolloff * (d - min))`, d clamped to [min, max] — DS3D/OpenAL "inverse
    /// distance clamped"; with rolloff 1 this is the physical 1/d (-6 dB per doubling).
    #[default]
    InverseClamped,
    /// `(min / d) ^ rolloff`, d clamped to [min, max] — rolloff scales the dB slope
    /// (rolloff 2 = -12 dB per doubling).
    PowerClamped,
    /// Linear fade from 1 at min to 0 at max (rolloff scales the slope).
    LinearClamped,
    /// Linear in dB: 0 dB at min distance falling to `-range_db` at max distance (rolloff
    /// ignored). With `mute_at_max_distance` the source is silent beyond max — together this
    /// is a software distance curve some engines compute themselves (e.g. a 40 dB range).
    LinearDbClamped(f32),
    /// No attenuation.
    None,
}

/// A 3D source (IDirectSound3DBuffer properties + the EAX source rolloff).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source3D {
    pub position: Vec3,
    pub velocity: Vec3,
    pub min_distance: f32,
    pub max_distance: f32,
    pub mode: Mode3D,
    /// Cone angles in degrees (full angle, 0..360).
    pub cone_inside_angle: f32,
    pub cone_outside_angle: f32,
    pub cone_orientation: Vec3,
    /// Level outside the outer cone in millibels (-10000..0).
    pub cone_outside_volume_mb: i32,
    /// Silence the source beyond max_distance (DSBCAPS_MUTE3DATMAXDISTANCE).
    pub mute_at_max_distance: bool,
    pub distance_model: DistanceModel,
    /// Distance rolloff of the reverb send (EAX RoomRolloffFactor; 0 = no attenuation).
    pub room_rolloff_factor: f32,
    /// Multiplier of the environment's air absorption for this source (EAX AirAbsorptionFactor).
    pub air_absorption_factor: f32,
}

impl Default for Source3D {
    fn default() -> Self {
        Source3D {
            position: [0.0; 3],
            velocity: [0.0; 3],
            min_distance: 1.0,
            max_distance: DEFAULT_MAX_DISTANCE,
            mode: Mode3D::Normal,
            cone_inside_angle: 360.0,
            cone_outside_angle: 360.0,
            cone_orientation: [0.0, 0.0, 1.0],
            cone_outside_volume_mb: 0,
            mute_at_max_distance: false,
            distance_model: DistanceModel::InverseClamped,
            room_rolloff_factor: 0.0,
            air_absorption_factor: 1.0,
        }
    }
}

/// Result of positioning one source for one block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spatialized {
    /// Distance x cone gain of the direct path.
    pub gain: f32,
    /// Stereo position, -1 left .. +1 right.
    pub pan: f32,
    /// Pitch multiplier from doppler.
    pub doppler: f32,
    /// Distance in metres (for air absorption).
    pub distance_m: f32,
    /// Distance in units, clamped to nothing (for extra rolloff computations).
    pub distance: f32,
    /// Distance gain for the reverb send (room rolloff).
    pub send_gain: f32,
}

/// Distance gain for `d` with the given model.
pub fn distance_gain(model: DistanceModel, d: f32, min: f32, max: f32, rolloff: f32) -> f32 {
    let min = min.max(1e-6);
    let max = max.max(min);
    let d = d.clamp(min, max);
    let r = rolloff.max(0.0);
    match model {
        DistanceModel::InverseClamped => min / (min + r * (d - min)),
        DistanceModel::PowerClamped => (min / d).powf(r),
        DistanceModel::LinearClamped => {
            if max > min { (1.0 - r * (d - min) / (max - min)).clamp(0.0, 1.0) } else { 1.0 }
        }
        DistanceModel::LinearDbClamped(range_db) => {
            let t = if max > min { (d - min) / (max - min) } else { 0.0 };
            crate::format::db_to_linear(-range_db.max(0.0) * t)
        }
        DistanceModel::None => 1.0,
    }
}

/// Cone gain: 1 inside the inner cone, the outside volume outside the outer cone, and a
/// linear-in-dB transition between. `angle_deg` is the angle between the cone orientation and
/// the source-to-listener direction.
pub fn cone_gain(angle_deg: f32, inside: f32, outside: f32, outside_mb: i32) -> f32 {
    let hi = inside.clamp(0.0, 360.0) * 0.5;
    let ho = outside.clamp(0.0, 360.0).max(inside) * 0.5;
    let out_db = outside_mb.clamp(-10000, 0) as f32 / 100.0;
    let db = if angle_deg <= hi {
        0.0
    } else if angle_deg >= ho {
        out_db
    } else {
        out_db * (angle_deg - hi) / (ho - hi)
    };
    if outside_mb <= -10000 && angle_deg >= ho { 0.0 } else { crate::format::db_to_linear(db) }
}

/// Doppler pitch multiplier. `dir_sl` is the unit vector from source to listener; velocities
/// in units/s; speed of sound converted with `distance_factor` (metres per unit).
pub fn doppler(dir_sl: Vec3, v_listener: Vec3, v_source: Vec3, distance_factor: f32, doppler_factor: f32) -> f32 {
    if doppler_factor <= 0.0 {
        return 1.0;
    }
    let c = SPEED_OF_SOUND / distance_factor.max(1e-6); // units per second
    let limit = c / doppler_factor * 0.99;
    let vl = dot(v_listener, dir_sl).clamp(-limit, limit);
    let vs = dot(v_source, dir_sl).clamp(-limit, limit);
    ((c - doppler_factor * vl) / (c - doppler_factor * vs)).clamp(0.1, 8.0)
}

/// Positions a source relative to the listener.
pub fn spatialize(l: &Listener, s: &Source3D) -> Spatialized {
    if s.mode == Mode3D::Disabled {
        return Spatialized { gain: 1.0, pan: 0.0, doppler: 1.0, distance_m: 0.0, distance: 0.0, send_gain: 1.0 };
    }
    // listener basis: right = top x front (left-handed: x right, y up, z forward)
    let front = norm(l.front).unwrap_or([0.0, 0.0, 1.0]);
    let right = norm(cross(l.top, front)).unwrap_or([1.0, 0.0, 0.0]);
    let up = cross(front, right);
    // source position relative to the listener, in listener coordinates, and in world space
    let (local, world_rel, v_listener, v_source) = match s.mode {
        Mode3D::HeadRelative => {
            let p = s.position;
            let world = [
                right[0] * p[0] + up[0] * p[1] + front[0] * p[2],
                right[1] * p[0] + up[1] * p[1] + front[1] * p[2],
                right[2] * p[0] + up[2] * p[1] + front[2] * p[2],
            ];
            (p, world, [0.0; 3], s.velocity)
        }
        _ => {
            let rel = sub(s.position, l.position);
            ([dot(rel, right), dot(rel, up), dot(rel, front)], rel, l.velocity, s.velocity)
        }
    };
    let d = len(local);
    let mut gain = distance_gain(s.distance_model, d, s.min_distance, s.max_distance, l.rolloff_factor);
    if s.mute_at_max_distance && d > s.max_distance {
        gain = 0.0;
    }
    let send_gain = distance_gain(DistanceModel::InverseClamped, d, s.min_distance, s.max_distance, s.room_rolloff_factor);
    let pan = if d > 1e-6 { (local[0] / d).clamp(-1.0, 1.0) } else { 0.0 };
    let mut dop = 1.0;
    if let Some(dir_ls) = norm(world_rel) {
        // cone: angle between the source's orientation and the direction to the listener
        if s.cone_inside_angle < 360.0 || s.cone_outside_angle < 360.0 {
            let orient = if s.mode == Mode3D::HeadRelative {
                let o = s.cone_orientation;
                [
                    right[0] * o[0] + up[0] * o[1] + front[0] * o[2],
                    right[1] * o[0] + up[1] * o[1] + front[1] * o[2],
                    right[2] * o[0] + up[2] * o[1] + front[2] * o[2],
                ]
            } else {
                s.cone_orientation
            };
            if let Some(o) = norm(orient) {
                let to_listener = [-dir_ls[0], -dir_ls[1], -dir_ls[2]];
                let ang = dot(o, to_listener).clamp(-1.0, 1.0).acos().to_degrees();
                gain *= cone_gain(ang, s.cone_inside_angle, s.cone_outside_angle, s.cone_outside_volume_mb);
            }
        }
        let dir_sl = [-dir_ls[0], -dir_ls[1], -dir_ls[2]];
        dop = doppler(dir_sl, v_listener, v_source, l.distance_factor, l.doppler_factor);
    }
    Spatialized { gain, pan, doppler: dop, distance_m: d * l.distance_factor, distance: d, send_gain }
}

/// Left/right gains for a spatialised source with `law`.
pub fn stereo_gains(sp: &Spatialized, law: PanLaw) -> (f32, f32) {
    let (l, r) = law.gains(sp.pan);
    (l * sp.gain, r * sp.gain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_clamped_matches_ds3d() {
        // rolloff 1: 1/d beyond min distance, -6 dB per doubling
        for &d in &[1.0f32, 2.0, 4.0, 10.0] {
            assert!((distance_gain(DistanceModel::InverseClamped, d, 1.0, 100.0, 1.0) - 1.0 / d).abs() < 1e-6);
        }
        assert_eq!(distance_gain(DistanceModel::InverseClamped, 0.2, 1.0, 100.0, 1.0), 1.0);
        assert!((distance_gain(DistanceModel::InverseClamped, 500.0, 1.0, 100.0, 1.0) - 0.01).abs() < 1e-6);
        assert_eq!(distance_gain(DistanceModel::InverseClamped, 50.0, 1.0, 100.0, 0.0), 1.0);
        assert!((distance_gain(DistanceModel::PowerClamped, 4.0, 1.0, 100.0, 2.0) - 1.0 / 16.0).abs() < 1e-6);
        // linear-in-dB: -20 dB halfway with a 40 dB range
        let g = distance_gain(DistanceModel::LinearDbClamped(40.0), 50.5, 1.0, 100.0, 0.0);
        assert!((g - 0.1).abs() < 1e-6);
        assert!((distance_gain(DistanceModel::LinearDbClamped(40.0), 100.0, 1.0, 100.0, 0.0) - 0.01).abs() < 1e-6);
    }

    #[test]
    fn cone() {
        assert_eq!(cone_gain(10.0, 90.0, 180.0, -2000), 1.0);
        assert!((cone_gain(90.0, 90.0, 180.0, -2000) - 0.1).abs() < 1e-6);
        assert!((cone_gain(67.5, 90.0, 180.0, -2000) - 0.316_227_8).abs() < 1e-5);
    }
}
