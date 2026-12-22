// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2021-2022 Elvin Chen

use super::*;
use nalgebra::*;
use crate::keyframes::*;

pub fn lock_horizon_angle(q: &UnitQuaternion<f64>, roll_correction: f64, lock_pitch: bool, pitch_correction: f64) -> UnitQuaternion<f64> {
    let x_axis = nalgebra::Vector3::<f64>::x_axis();
    let y_axis = nalgebra::Vector3::<f64>::y_axis();
    let z_axis = nalgebra::Vector3::<f64>::z_axis();

    let test_vec = q * nalgebra::Vector3::<f64>::z_axis();
    let pitch    = if lock_pitch { pitch_correction } else { (-test_vec.z).asin() };
    let yaw      = test_vec.y.simd_atan2(test_vec.x);

    let rot_yaw   = UnitQuaternion::from_axis_angle(&y_axis, yaw);
    let rot_pitch = UnitQuaternion::from_axis_angle(&x_axis, pitch);
    let rot_roll  = UnitQuaternion::from_axis_angle(&z_axis, roll_correction);

    let initial_quat = UnitQuaternion::from_axis_angle(&y_axis, std::f64::consts::FRAC_PI_2) * UnitQuaternion::from_axis_angle(&z_axis, std::f64::consts::FRAC_PI_2);

    initial_quat * rot_yaw * rot_pitch * rot_roll
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct HorizonLock {
    pub lock_enabled: bool,
    pub horizonlockpercent: f64,
    pub horizonroll: f64,
    pub lock_pitch: bool,
    pub horizonpitch: f64,
    pub automatic_lock: bool,
    pub turn_threshold: f64,
    pub turn_smoothing_ms: f64,
    pub turn_multiplier: f64,
    pub tilt_accel_limit: f64,
}

impl Default for HorizonLock {
    fn default() -> Self { Self {
        lock_enabled: false,
        horizonlockpercent: 100.0,
        horizonroll: 0.0,
        lock_pitch: false,
        horizonpitch: 0.0,
        automatic_lock: false,
        turn_threshold: 5.0,
        turn_smoothing_ms: 500.0,
        turn_multiplier: 1.0,
        tilt_accel_limit: f64::INFINITY,
    } }
}

impl HorizonLock {
    pub fn set_horizon(&mut self, lock_percent: f64, roll: f64, lock_pitch: bool, pitch: f64, automatic_lock: bool, turn_threshold: f64, turn_smoothing_ms: f64, turn_multiplier: f64, tilt_accel_limit: f64) {
        self.horizonroll = roll;
        self.horizonlockpercent = lock_percent;
        self.lock_enabled = self.horizonlockpercent > 1e-6;
        self.horizonpitch = pitch;
        self.lock_pitch = lock_pitch;
        self.automatic_lock = automatic_lock;
        self.turn_threshold = turn_threshold;
        self.turn_smoothing_ms = turn_smoothing_ms;
        self.turn_multiplier = turn_multiplier;
        self.tilt_accel_limit = tilt_accel_limit;
    }

    pub fn get_checksum(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        hasher.write_u64(self.horizonlockpercent.to_bits());
        hasher.write_u64(self.horizonroll.to_bits());
        hasher.write_u8(self.lock_pitch as u8);
        hasher.write_u64(self.horizonpitch.to_bits());
        hasher.write_u8(self.automatic_lock as u8);
        hasher.write_u64(self.turn_threshold.to_bits());
        hasher.write_u64(self.turn_smoothing_ms.to_bits());
        hasher.write_u64(self.turn_multiplier.to_bits());
        hasher.write_u64(self.tilt_accel_limit.to_bits());
        hasher.finish()
    }

    // afterwedd: each orientation on its own, on several threads, and the parameters that are the same all through the clip
    // asked for once
    pub fn lock(&self, quats: &mut TimeQuat, org_quats: &TimeQuat, grav: &Option<crate::gyro_source::TimeVec>, use_grav: bool, _int_method: usize, compute_params: &ComputeParams) {
        use rayon::prelude::*;
        let keyframes = &compute_params.keyframes;
        if quats.is_empty() || !(self.lock_enabled || keyframes.is_keyframed(&KeyframeType::LockHorizonAmount)) { return; }

        let horizonlockpercent = keyframes.track(&KeyframeType::LockHorizonAmount, self.horizonlockpercent, quats.times());
        // Nothing of the lock: each orientation as it is. The plugins' amount is keyframed for the core, and 0 by default
        if horizonlockpercent.steady() == Some(0.0) { return; }
        let video_rotation = keyframes.track(&KeyframeType::VideoRotation, compute_params.video_rotation, quats.times());
        let horizonroll = keyframes.track(&KeyframeType::LockHorizonRoll, self.horizonroll, quats.times());
        let tilts = if self.automatic_lock { self.dynamic_tilts(quats.times(), org_quats) } else { Vec::new() };
        let total_horizonroll_deg = |i: usize| horizonroll.at(i) + video_rotation.at(i) + tilts.get(i).copied().unwrap_or(0.0);

        const PIECE: usize = 2048;
        if let Some(gvec) = grav && !gvec.is_empty() && use_grav {
            let z_axis = nalgebra::Vector3::<f64>::z_axis();
            let y_axis = nalgebra::Vector3::<f64>::y_axis();
            let same_times = quats.times() == org_quats.times();
            let (times, orientations) = quats.split_mut();
            orientations.par_iter_mut().with_min_len(PIECE).enumerate().for_each(|(i, smoothed_ori)| {
                let ts = &times[i];
                let gv = Self::interpolate_gravity_vector(gvec, *ts).unwrap_or(*y_axis);
                let org = if same_times { &org_quats.as_slice()[i] } else { org_quats.get(ts).unwrap_or(smoothed_ori) };
                let ori = org.to_rotation_matrix();

                let correction = ori.inverse() * smoothed_ori.to_rotation_matrix();
                let angle_corr = (-correction[(0, 1)]).simd_atan2(correction[(0, 0)]);

                let locked_ori = smoothed_ori.to_rotation_matrix() * Rotation3::from_axis_angle(&z_axis, -angle_corr + gv[0].simd_atan2(gv[1]) + total_horizonroll_deg(i) * std::f64::consts::PI / 180.0);
                *smoothed_ori = UnitQuaternion::from_rotation_matrix(&locked_ori).slerp(smoothed_ori, 1.0 - horizonlockpercent.at(i) / 100.0)
            });
            return;
        }

        let horizonpitch = keyframes.track(&KeyframeType::LockHorizonPitch, self.horizonpitch, quats.times());
        let lock_pitch = keyframes.track(&KeyframeType::LockHorizonPitchEnabled, if self.lock_pitch { 1.0 } else { 0.0 }, quats.times());
        quats.as_mut_slice().par_iter_mut().with_min_len(PIECE).enumerate().for_each(|(i, smoothed_ori)| {
            *smoothed_ori = lock_horizon_angle(smoothed_ori, total_horizonroll_deg(i) * std::f64::consts::PI / 180.0, lock_pitch.at(i) != 0.0, horizonpitch.at(i) * std::f64::consts::PI / 180.0).slerp(smoothed_ori, 1.0 - horizonlockpercent.at(i) / 100.0);
        });
    }

    /// The automatic lock's tilt (deg) at each of the times `times`: proportional to the roll rate of `org_quats` where it's
    /// above the threshold, with a smooth ramping so threshold crossing isn't instantaneous
    fn dynamic_tilts(&self, times: &[i64], org_quats: &TimeQuat) -> Vec<f64> {
        let tau_s: f64 = self.turn_smoothing_ms / 1000.0;
        let mut roll_rates = crate::gyro_source::TimeMap::<f64>::new();
        {
            let mut prev_roll: Option<f64> = None;
            let mut prev_ts: Option<i64> = None;
            let mut prev_smoothed: Option<f64> = None;
            for (ts, org_quat) in org_quats.iter() {
                let current_euler = org_quat.euler_angles();
                let current_roll: f64 = current_euler.2;
                if let (Some(pr), Some(pt)) = (prev_roll, prev_ts) {
                    let dt = (*ts as f64 - pt as f64) / 1_000_000.0;
                    if dt > 0.0 && dt < 1.0 {
                        let mut diff_deg: f64 = (current_roll - pr).to_degrees();
                        while diff_deg > 180.0 { diff_deg -= 360.0; }
                        while diff_deg < -180.0 { diff_deg += 360.0; }
                        let rate = diff_deg / dt;

                        let alpha = if tau_s <= 0.0 { 1.0 } else { dt / (tau_s + dt) };
                        let smoothed = if let Some(prev) = prev_smoothed {
                            prev * (1.0 - alpha) + rate * alpha
                        } else {
                            rate
                        };
                        prev_smoothed = Some(smoothed);
                        roll_rates.insert(*ts, smoothed);
                    }
                }
                prev_roll = Some(current_roll);
                prev_ts = Some(*ts);
            }
        }

        let mut prev: Option<(f64, i64)> = None; // the previous tilt and its time
        times.iter().map(|ts| {
            // Target tilt (deg): proportional to roll rate if above threshold, otherwise 0
            let target = if let Some(&roll_rate) = roll_rates.get(ts) {
                if roll_rate.abs() > self.turn_threshold { roll_rate * self.turn_multiplier } else { 0.0 }
            } else { 0.0 };

            // Compute smoothing alpha based on time since previous tilt sample
            let mut accel_limited = target;
            if let Some((prev_tilt, prev_ts)) = prev {
                let dt = (*ts as f64 - prev_ts as f64) / 1_000_000.0;
                let alpha = if tau_s <= 0.0 { 1.0 } else { (dt / (tau_s + dt)).max(0.0).min(1.0) };
                let smoothed = prev_tilt * (1.0 - alpha) + target * alpha;
                accel_limited = smoothed;

                // Apply acceleration/deceleration limit
                if self.tilt_accel_limit.is_finite() && dt > 0.0 {
                    let max_change = self.tilt_accel_limit * dt;
                    let change = smoothed - prev_tilt;
                    if change.abs() > max_change {
                        accel_limited = prev_tilt + change.signum() * max_change;
                    }
                }
            }

            prev = Some((accel_limited, *ts));
            accel_limited
        }).collect()
    }

    pub fn interpolate_gravity_vector(gravs: &crate::gyro_source::TimeVec, timestamp_us: i64) -> Option<Vector3<f64>> {
        match gravs.len() {
            0 => None,
            1 => gravs.values().next().cloned(),
            _ => {
                if let Some(&first_ts) = gravs.keys().next() {
                    if let Some(&last_ts) = gravs.keys().next_back() {
                        let lookup_ts = timestamp_us.min(last_ts).max(first_ts);
                        if let Some(offs1) = gravs.range(..=lookup_ts).next_back() {
                            if *offs1.0 == lookup_ts {
                                return Some(*offs1.1);
                            }
                            if let Some(offs2) = gravs.range(lookup_ts..).next() {
                                let time_delta = (offs2.0 - offs1.0) as f64;
                                let fract = (timestamp_us - offs1.0) as f64 / time_delta;
                                return Some(offs1.1 + (offs2.1 - offs1.1) * fract);
                            }
                        }
                    }
                }

                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_changes_with_every_setting() {
        let checksum = |f: fn(&mut HorizonLock)| { let mut h = HorizonLock::default(); f(&mut h); h.get_checksum() };
        let default = HorizonLock::default().get_checksum();
        let changes: [fn(&mut HorizonLock); 9] = [
            |h| h.horizonlockpercent = 50.0,
            |h| h.horizonroll = 10.0,
            |h| h.lock_pitch = true,
            |h| h.horizonpitch = 10.0,
            |h| h.automatic_lock = true,
            |h| h.turn_threshold = 10.0,
            |h| h.turn_smoothing_ms = 100.0,
            |h| h.turn_multiplier = 2.0,
            |h| h.tilt_accel_limit = 100.0,
        ];
        for f in changes {
            assert_ne!(checksum(f), default);
        }
    }
}
