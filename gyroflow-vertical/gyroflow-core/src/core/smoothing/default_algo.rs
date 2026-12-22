// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2021-2022 Aphobius

// 1. Calculate velocity for each quaternion
// 2. Smooth the velocities
// 3. Multiply max velocity (500 deg/s) with slider value
// 4. Perform plain 3D smoothing with varying alpha, where each alpha is interpolated between 1s smoothness at 0 velocity, 0.1s smoothness at max velocity and extrapolated above that
// 5. This way, low velocities are smoothed using 1s smoothness, but high velocities are smoothed using 0.1s smoothness at max velocity (500 deg/s multiplied by slider) and gradually lower smoothness above that
// 6. Calculate distance from smoothed quaternions to raw quaternions
// 7. Normalize distance and set everything bellow 0.5 to 0.0
// 8. Smooth distance
// 9. Normalize distance again and change range to 0.5 - 1.0
// 10. Perform plain 3D smoothing, on the last smoothed quaternions, with varying alpha, interpolated between 1s and 0.1s smoothness based on previously calculated velocity multiplied by the distance

use std::collections::BTreeMap;

use super::*;
use nalgebra::*;
use crate::keyframes::*;

const MAX_VELOCITY: f64 = 500.0;
// Use 120 diagonal FOV as reference. Anything below (long focal length) scales the smoothness down. Anything above (short focal length) scales the smoothness up.
// This is needed, because the same rotation at long focal length will be much larger actual image rotation than at short focal length.
const FOV_REFERENCE: f64 = 120.0;
const RAD_TO_DEG: f64 = 180.0 / std::f64::consts::PI;

#[derive(Clone)]
pub struct DefaultAlgo {
    pub smoothness: f64,
    pub smoothness_pitch: f64,
    pub smoothness_yaw: f64,
    pub smoothness_roll: f64,
    pub per_axis: bool,
    pub second_pass: bool,
    pub trim_range_only: bool,
    pub max_smoothness: f64,
    pub alpha_0_1s: f64,
}

impl Default for DefaultAlgo {
    fn default() -> Self { Self {
        smoothness: 0.5,
        smoothness_pitch: 0.5,
        smoothness_yaw: 0.5,
        smoothness_roll: 0.5,
        per_axis: false,
        second_pass: true,
        trim_range_only: true,
        max_smoothness: 1.0,
        alpha_0_1s: 0.1
    } }
}

impl SmoothingAlgorithm for DefaultAlgo {
    fn get_name(&self) -> String { "Default".to_owned() }

    fn set_parameter(&mut self, name: &str, val: f64) {
        match name {
            "smoothness"       => self.smoothness = val,
            "smoothness_pitch" => self.smoothness_pitch = val,
            "smoothness_yaw"   => self.smoothness_yaw = val,
            "smoothness_roll"  => self.smoothness_roll = val,
            "per_axis"         => self.per_axis = val > 0.1,
            // "second_pass"      => self.second_pass = val > 0.1,
            "trim_range_only"  => self.trim_range_only = val > 0.1,
            "max_smoothness"   => self.max_smoothness = val,
            "alpha_0_1s"       => self.alpha_0_1s = val,
            _ => log::error!("Invalid parameter name: {}", name)
        }
    }
    fn get_parameter(&self, name: &str) -> f64 {
        match name {
            "smoothness"       => self.smoothness,
            "smoothness_pitch" => self.smoothness_pitch,
            "smoothness_yaw"   => self.smoothness_yaw,
            "smoothness_roll"  => self.smoothness_roll,
            "per_axis"         => if self.per_axis { 1.0 } else { 0.0 },
            // "second_pass"      => if self.second_pass { 1.0 } else { 0.0 },
            "trim_range_only"  => if self.trim_range_only { 1.0 } else { 0.0 },
            "max_smoothness"   => self.max_smoothness,
            "alpha_0_1s"       => self.alpha_0_1s,
            _ => 0.0
        }
    }

    fn get_parameters_json(&self) -> serde_json::Value {
        serde_json::json!([
            {
                "name": "smoothness",
                "description": "Smoothness",
                "type": "SliderWithField",
                "from": 0.001,
                "to": 1.0,
                "value": self.smoothness,
                "default": 0.5,
                "unit": "",
                "precision": 3,
                "keyframe": "SmoothingParamSmoothness"
            },
            {
                "name": "smoothness_pitch",
                "description": "Pitch smoothness",
                "type": "SliderWithField",
                "from": 0.001,
                "to": 1.0,
                "value": self.smoothness_pitch,
                "default": 0.5,
                "unit": "",
                "precision": 3,
                "keyframe": "SmoothingParamPitch"
            },
            {
                "name": "smoothness_yaw",
                "description": "Yaw smoothness",
                "type": "SliderWithField",
                "from": 0.001,
                "to": 1.0,
                "value": self.smoothness_yaw,
                "default": 0.5,
                "unit": "",
                "precision": 3,
                "keyframe": "SmoothingParamYaw"
            },
            {
                "name": "smoothness_roll",
                "description": "Roll smoothness",
                "type": "SliderWithField",
                "from": 0.001,
                "to": 1.0,
                "value": self.smoothness_roll,
                "default": 0.5,
                "unit": "",
                "precision": 3,
                "keyframe": "SmoothingParamRoll"
            },
            {
                "name": "per_axis",
                "description": "Per axis",
                "advanced": true,
                "type": "CheckBox",
                "default": self.per_axis,
                "value": if self.per_axis { 1.0 } else { 0.0 },
                "custom_qml": "Connections { function onCheckedChanged() {
                    const checked = root.getParamElement('per_axis').checked;
                    root.getParamElement('smoothness-label').visible = !checked;
                    root.getParamElement('smoothness_pitch-label').visible = checked;
                    root.getParamElement('smoothness_yaw-label').visible = checked;
                    root.getParamElement('smoothness_roll-label').visible = checked;
                }}"
            },
            /*{
                "name": "second_pass",
                "description": "Second smoothing pass",
                "advanced": true,
                "type": "CheckBox",
                "default": self.second_pass,
                "value": if self.second_pass { 1.0 } else { 0.0 },
            },*/
            {
                "name": "trim_range_only",
                "description": "Only within trim range",
                "advanced": true,
                "type": "CheckBox",
                "default": self.trim_range_only,
                "value": if self.trim_range_only { 1.0 } else { 0.0 },
            },
            {
                "name": "max_smoothness",
                "description": "Max smoothness",
                "advanced": true,
                "type": "SliderWithField",
                "from": 0.1,
                "to": 5.0,
                "value": self.max_smoothness,
                "default": 1.0,
                "precision": 3,
                "unit": "s",
                "keyframe": "SmoothingParamTimeConstant"
            },
            {
                "name": "alpha_0_1s",
                "description": "Max smoothness at high velocity",
                "advanced": true,
                "type": "SliderWithField",
                "from": 0.01,
                "to": 1.0,
                "value": self.alpha_0_1s,
                "default": 0.1,
                "precision": 3,
                "unit": "s",
                "keyframe": "SmoothingParamTimeConstant2"
            }
        ])
    }

    fn get_status_json(&self) -> serde_json::Value {
        serde_json::json!([])
    }

    fn get_checksum(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        hasher.write_u64(self.smoothness.to_bits());
        hasher.write_u64(self.smoothness_pitch.to_bits());
        hasher.write_u64(self.smoothness_yaw.to_bits());
        hasher.write_u64(self.smoothness_roll.to_bits());
        hasher.write_u64(self.max_smoothness.to_bits());
        hasher.write_u64(self.alpha_0_1s.to_bits());
        hasher.write_u8(if self.per_axis { 1 } else { 0 });
        hasher.write_u8(if self.second_pass { 1 } else { 0 });
        hasher.finish()
    }

    fn smooth(&self, quats: &TimeQuat, duration_ms: f64, compute_params: &ComputeParams) -> TimeQuat { // TODO Result<>?
        if quats.is_empty() || duration_ms <= 0.0 { return quats.clone(); }

        let sample_rate: f64 = quats.len() as f64 / (duration_ms / 1000.0);
        let rad_to_deg_per_sec: f64 = sample_rate * RAD_TO_DEG;

        let get_alpha = |time_constant: f64| {
            1.0 - (-(1.0 / sample_rate) / time_constant).exp()
        };
        let noop = |v| v;

        let keyframes = &compute_params.keyframes;

        let quats = Smoothing::get_trimmed_quats(quats, self.trim_range_only, &compute_params.trim_ranges_motion_us());
        let quats = quats.as_ref();

        // afterwedd: one smoothness for all of the axes, the usual, is smoothed with the same steps as below, in lists
        if !self.per_axis {
            // `get_keyframed_param`'s values, by the orientation
            let speed_matters = compute_params.video_speed_affects_smoothing && (compute_params.video_speed != 1.0 || keyframes.is_keyframed(&KeyframeType::VideoSpeed));
            let speed = compute_params.video_speed_affects_smoothing.then(|| keyframes.track(&KeyframeType::VideoSpeed, compute_params.video_speed, quats.times()));
            let param = |typ: &KeyframeType, def: f64, cb: &(dyn Fn(f64) -> f64 + Sync)| -> Track {
                if !(keyframes.is_keyframed(typ) || speed_matters) { return Track::Steady(cb(def)); }
                let value = |mut val: f64, speed: Option<f64>| {
                    if let Some(speed) = speed {
                        let vid_speed = speed.abs();
                        if typ == &KeyframeType::SmoothingParamTimeConstant || typ == &KeyframeType::SmoothingParamTimeConstant2 {
                            val *= 1.0 + ((vid_speed - 1.0) / 2.0);
                        } else {
                            val *= vid_speed;
                        }
                    }
                    cb(val)
                };
                use rayon::prelude::*;
                match (keyframes.track(typ, def, quats.times()), &speed) {
                    (Track::Steady(val), None) => Track::Steady(value(val, None)),
                    (Track::Steady(val), Some(Track::Steady(speed))) => Track::Steady(value(val, Some(*speed))),
                    (val, speed) => Track::Each((0..quats.len()).into_par_iter().with_min_len(1024).map(|i| value(val.at(i), speed.as_ref().map(|x| x.at(i)))).collect()),
                }
            };
            let alpha_smoothness = param(&KeyframeType::SmoothingParamTimeConstant, self.max_smoothness, &get_alpha);
            let alpha_0_1s = param(&KeyframeType::SmoothingParamTimeConstant2, self.alpha_0_1s, &get_alpha);
            let smoothness = param(&KeyframeType::SmoothingParamSmoothness, self.smoothness, &noop);
            return self.smooth_lists(quats, rad_to_deg_per_sec, &alpha_smoothness, &alpha_0_1s, get_alpha(self.alpha_0_1s), &smoothness, compute_params);
        }

        let get_keyframed_param = |typ: &KeyframeType, def: f64, cb: &dyn Fn(f64) -> f64| -> BTreeMap<i64, f64> {
            let mut ret = BTreeMap::<i64, f64>::new();
            if keyframes.is_keyframed(typ) || (compute_params.video_speed_affects_smoothing && (compute_params.video_speed != 1.0 || keyframes.is_keyframed(&KeyframeType::VideoSpeed))) {
                ret = quats.iter().map(|(ts, _)| {
                    let timestamp_ms = *ts as f64 / 1000.0;
                    let mut val = keyframes.value_at_gyro_timestamp(typ, timestamp_ms).unwrap_or(def);
                    if compute_params.video_speed_affects_smoothing {
                        let vid_speed = keyframes.value_at_gyro_timestamp(&KeyframeType::VideoSpeed, timestamp_ms).unwrap_or(compute_params.video_speed).abs();
                        if typ == &KeyframeType::SmoothingParamTimeConstant || typ == &KeyframeType::SmoothingParamTimeConstant2 {
                            val *= 1.0 + ((vid_speed - 1.0) / 2.0);
                        } else {
                            val *= vid_speed;
                        }
                    }
                    (*ts, cb(val))
                }).collect();
            }
            ret
        };

        let alpha_smoothness_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamTimeConstant, self.max_smoothness, &get_alpha);
        let alpha_0_1s_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamTimeConstant2, self.alpha_0_1s, &get_alpha);
        let smoothness_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamSmoothness, self.smoothness, &noop);
        let smoothness_pitch_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamPitch, self.smoothness_pitch, &noop);
        let smoothness_yaw_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamYaw, self.smoothness_yaw, &noop);
        let smoothness_roll_per_timestamp = get_keyframed_param(&KeyframeType::SmoothingParamRoll, self.smoothness_roll, &noop);

        let alpha_smoothness = get_alpha(self.max_smoothness);
        let alpha_0_1s = get_alpha(self.alpha_0_1s);

        // Calculate velocity
        let mut velocity = BTreeMap::<i64, Vector3<f64>>::new();

        let first_quat = quats.iter().next().unwrap(); // First quat
        velocity.insert(*first_quat.0, Vector3::from_element(0.0));

        let mut prev_quat = *quats.iter().next().unwrap().1; // First quat
        for (timestamp, quat) in quats.iter().skip(1) {
            let dist = prev_quat.inverse() * quat;
            if self.per_axis {
                let euler = dist.euler_angles();
                velocity.insert(*timestamp, Vector3::new(
                    euler.0.abs() * rad_to_deg_per_sec,
                    euler.1.abs() * rad_to_deg_per_sec,
                    euler.2.abs() * rad_to_deg_per_sec
                ));
            } else {
                velocity.insert(*timestamp, Vector3::from_element(dist.angle() * rad_to_deg_per_sec));
            }
            prev_quat = *quat;
        }

        // Smooth velocity
        let mut prev_velocity = *velocity.iter().next().unwrap().1; // First velocity
        for (_timestamp, vel) in velocity.iter_mut().skip(1) {
            *vel = prev_velocity * (1.0 - alpha_0_1s) + *vel * alpha_0_1s;
            prev_velocity = *vel;
        }
        for (_timestamp, vel) in velocity.iter_mut().rev().skip(1) {
            *vel = prev_velocity * (1.0 - alpha_0_1s) + *vel * alpha_0_1s;
            prev_velocity = *vel;
        }

        // Normalize velocity
        for (ts, vel) in velocity.iter_mut() {
            let smoothness_pitch = smoothness_pitch_per_timestamp.get(ts).unwrap_or(&self.smoothness_pitch);
            let smoothness_yaw   = smoothness_yaw_per_timestamp  .get(ts).unwrap_or(&self.smoothness_yaw);
            let smoothness_roll  = smoothness_roll_per_timestamp .get(ts).unwrap_or(&self.smoothness_roll);
            let smoothness       = smoothness_per_timestamp      .get(ts).unwrap_or(&self.smoothness);

            let frame = compute_params.frame_at_timestamp(*ts as f64 / 1000.0) as usize;
            let mut fov_ratio = if compute_params.camera_diagonal_fovs.len() == 1 {
                compute_params.camera_diagonal_fovs[0] / FOV_REFERENCE
            } else {
                compute_params.camera_diagonal_fovs.get(frame).map(|x| *x / FOV_REFERENCE).unwrap_or(1.0)
            };

            if let Some(fov_limit_ratio) = compute_params.smoothing_fov_limit_per_frame.get(frame) {
                fov_ratio *= *fov_limit_ratio;
            }

            // Calculate max velocity
            let mut max_velocity = [MAX_VELOCITY, MAX_VELOCITY, MAX_VELOCITY];
            if self.per_axis {
                max_velocity[0] *= smoothness_pitch * fov_ratio;
                max_velocity[1] *= smoothness_yaw   * fov_ratio;
                max_velocity[2] *= smoothness_roll  * fov_ratio;
            } else {
                max_velocity[0] *= smoothness * fov_ratio;
            }

            // Doing this to get similar max zoom as without second pass
            if self.second_pass {
                max_velocity[0] *= 0.5;
                if self.per_axis {
                    max_velocity[1] *= 0.5;
                    max_velocity[2] *= 0.5;
                }
            }

            vel[0] /= max_velocity[0];
            if self.per_axis {
                vel[1] /= max_velocity[1];
                vel[2] /= max_velocity[2];
            }
        }

        // Plain 3D smoothing with varying alpha
        // Forward pass
        let mut q = *quats.iter().next().unwrap().1;
        let smoothed1: TimeQuat = quats.iter().map(|(ts, x)| {
            let ratio = velocity[ts];
            let alpha_smoothness = alpha_smoothness_per_timestamp.get(ts).unwrap_or(&alpha_smoothness);
            let alpha_0_1s = alpha_0_1s_per_timestamp.get(ts).unwrap_or(&alpha_0_1s);
            if self.per_axis {
                let pitch_factor = alpha_smoothness * (1.0 - ratio[0]) + alpha_0_1s * ratio[0];
                let yaw_factor = alpha_smoothness * (1.0 - ratio[1]) + alpha_0_1s * ratio[1];
                let roll_factor = alpha_smoothness * (1.0 - ratio[2]) + alpha_0_1s * ratio[2];

                let euler_rot = (q.inverse() * x).euler_angles();

                let quat_rot = Quat64::from_euler_angles(
                    euler_rot.0 * pitch_factor.min(1.0),
                    euler_rot.1 * yaw_factor.min(1.0),
                    euler_rot.2 * roll_factor.min(1.0),
                );
                q *= quat_rot;
            } else {
                let val = alpha_smoothness * (1.0 - ratio[0]) + alpha_0_1s * ratio[0];
                q = slerp_toward(&q, x, val.min(1.0));
            }
            (*ts, q)
        }).collect();

        // Reverse pass
        let mut q = *smoothed1.iter().next_back().unwrap().1;
        let smoothed2: TimeQuat = smoothed1.into_iter().rev().map(|(ts, x)| {
            let alpha_smoothness = alpha_smoothness_per_timestamp.get(&ts).unwrap_or(&alpha_smoothness);
            let alpha_0_1s = alpha_0_1s_per_timestamp.get(&ts).unwrap_or(&alpha_0_1s);
            let ratio = velocity[&ts];
            if self.per_axis {
                let pitch_factor = alpha_smoothness * (1.0 - ratio[0]) + alpha_0_1s * ratio[0];
                let yaw_factor = alpha_smoothness * (1.0 - ratio[1]) + alpha_0_1s * ratio[1];
                let roll_factor = alpha_smoothness * (1.0 - ratio[2]) + alpha_0_1s * ratio[2];

                let euler_rot = (q.inverse() * x).euler_angles();

                let quat_rot = Quat64::from_euler_angles(
                    euler_rot.0 * pitch_factor.min(1.0),
                    euler_rot.1 * yaw_factor.min(1.0),
                    euler_rot.2 * roll_factor.min(1.0),
                );
                q *= quat_rot;
            } else {
                let val = alpha_smoothness * (1.0 - ratio[0]) + alpha_0_1s * ratio[0];
                q = slerp_toward(&q, &x, val.min(1.0));
            }
            (ts, q)
        }).collect();

        if !self.second_pass {
            return smoothed2;
        }

        // Calculate distance
        let mut distance = BTreeMap::<i64, Vector3<f64>>::new();
        let mut max_distance = Vector3::from_element(0.0);
        for (ts, quat) in smoothed2.iter() {
            let dist = quats[ts].inverse() * quat;
            if self.per_axis {
                let euler = dist.euler_angles();
                distance.insert(*ts, Vector3::new(
                    euler.0.abs(),
                    euler.1.abs(),
                    euler.2.abs()
                ));
                if euler.0.abs() > max_distance[0] { max_distance[0] = euler.0.abs(); }
                if euler.1.abs() > max_distance[1] { max_distance[1] = euler.1.abs(); }
                if euler.2.abs() > max_distance[2] { max_distance[2] = euler.2.abs(); }
            } else {
                distance.insert(*ts, Vector3::from_element(dist.angle()));
                if dist.angle() > max_distance[0] { max_distance[0] = dist.angle(); }
            }
        }

        // Normalize distance and discard under 0.5
        for (_ts, dist) in distance.iter_mut() {
            dist[0] /= max_distance[0];
            if dist[0] < 0.5 { dist[0] = 0.0; }
            if self.per_axis {
                dist[1] /= max_distance[1];
                if dist[1] < 0.5 { dist[1] = 0.0; }
                dist[2] /= max_distance[2];
                if dist[2] < 0.5 { dist[2] = 0.0; }
            }
        }

        // Smooth distance
        let mut prev_dist = *distance.iter().next().unwrap().1;
        for (_timestamp, dist) in distance.iter_mut().skip(1) {
            *dist = prev_dist * (1.0 - alpha_0_1s) + *dist * alpha_0_1s;
            prev_dist = *dist;
        }
        for (_timestamp, dist) in distance.iter_mut().rev().skip(1) {
            *dist = prev_dist * (1.0 - alpha_0_1s) + *dist * alpha_0_1s;
            prev_dist = *dist;
        }

        // Get max distance
        max_distance = Vector3::from_element(0.0);
        for (_ts, dist) in distance.iter_mut() {
            if dist[0] > max_distance[0] { max_distance[0] = dist[0]; }
            if self.per_axis {
                if dist[1] > max_distance[1] { max_distance[1] = dist[1]; }
                if dist[2] > max_distance[2] { max_distance[2] = dist[2]; }
            }
        }

        // Normalize distance and change range to 0.5 - 1.0
        for (_ts, dist) in distance.iter_mut() {
            dist[0] /= max_distance[0];
            dist[0] = (dist[0] + 1.0) / 2.0;
            if self.per_axis {
                dist[1] /= max_distance[1];
                dist[1] = (dist[1] + 1.0) / 2.0;
                dist[2] /= max_distance[2];
                dist[2] = (dist[2] + 1.0) / 2.0;
            }
        }

        // Plain 3D smoothing with varying alpha
        // Forward pass
        let mut q = *smoothed2.iter().next().unwrap().1;
        let smoothed1: TimeQuat = smoothed2.into_iter().map(|(ts, x)| {
            let alpha_smoothness = alpha_smoothness_per_timestamp.get(&ts).unwrap_or(&alpha_smoothness);
            let alpha_0_1s = alpha_0_1s_per_timestamp.get(&ts).unwrap_or(&alpha_0_1s);
            let vel_ratio = velocity[&ts];
            let dist_ratio = distance[&ts];
            if self.per_axis {
                let pitch_factor = alpha_smoothness * (1.0 - vel_ratio[0] * dist_ratio[0]) + alpha_0_1s * vel_ratio[0] * dist_ratio[0];
                let yaw_factor = alpha_smoothness * (1.0 - vel_ratio[1] * dist_ratio[1]) + alpha_0_1s * vel_ratio[1] * dist_ratio[1];
                let roll_factor = alpha_smoothness * (1.0 - vel_ratio[2] * dist_ratio[2]) + alpha_0_1s * vel_ratio[2] * dist_ratio[2];

                let euler_rot = (q.inverse() * x).euler_angles();

                let quat_rot = Quat64::from_euler_angles(
                    euler_rot.0 * pitch_factor.min(1.0),
                    euler_rot.1 * yaw_factor.min(1.0),
                    euler_rot.2 * roll_factor.min(1.0),
                );
                q *= quat_rot;
            } else {
                let val = alpha_smoothness * (1.0 - vel_ratio[0] * dist_ratio[0]) + alpha_0_1s * vel_ratio[0] * dist_ratio[0];
                q = slerp_toward(&q, &x, val.min(1.0));
            }
            (ts, q)
        }).collect();

        // Reverse pass
        let mut q = *smoothed1.iter().next_back().unwrap().1;
        smoothed1.into_iter().rev().map(|(ts, x)| {
            let alpha_smoothness = alpha_smoothness_per_timestamp.get(&ts).unwrap_or(&alpha_smoothness);
            let alpha_0_1s = alpha_0_1s_per_timestamp.get(&ts).unwrap_or(&alpha_0_1s);
            let vel_ratio = velocity[&ts];
            let dist_ratio = distance[&ts];
            if self.per_axis {
                let pitch_factor = alpha_smoothness * (1.0 - vel_ratio[0] * dist_ratio[0]) + alpha_0_1s * vel_ratio[0] * dist_ratio[0];
                let yaw_factor = alpha_smoothness * (1.0 - vel_ratio[1] * dist_ratio[1]) + alpha_0_1s * vel_ratio[1] * dist_ratio[1];
                let roll_factor = alpha_smoothness * (1.0 - vel_ratio[2] * dist_ratio[2]) + alpha_0_1s * vel_ratio[2] * dist_ratio[2];

                let euler_rot = (q.inverse() * x).euler_angles();

                let quat_rot = Quat64::from_euler_angles(
                    euler_rot.0 * pitch_factor.min(1.0),
                    euler_rot.1 * yaw_factor.min(1.0),
                    euler_rot.2 * roll_factor.min(1.0),
                );
                q *= quat_rot;
            } else {
                let val = alpha_smoothness * (1.0 - vel_ratio[0] * dist_ratio[0]) + alpha_0_1s * vel_ratio[0] * dist_ratio[0];
                q = slerp_toward(&q, &x, val.min(1.0));
            }
            (ts, q)
        }).collect()
    }
}

impl DefaultAlgo {
    /// `smooth` with the same smoothness for all of the axes: what it computes, step by step, of orientations in a list, and
    /// what's of one orientation alone on several threads. `alpha_smoothness`, `alpha_0_1s` and `smoothness` are the
    /// settings at each orientation, and `alpha_velocity` the one the velocity and the distance are smoothed with
    #[allow(clippy::too_many_arguments)]
    fn smooth_lists(&self, quats: &TimeQuat, rad_to_deg_per_sec: f64, alpha_smoothness: &Track, alpha_0_1s: &Track, alpha_velocity: f64, smoothness: &Track, compute_params: &ComputeParams) -> TimeQuat {
        use rayon::prelude::*;
        const PIECE: usize = 4096;
        let (times, raw) = (quats.times(), quats.as_slice());
        let n = raw.len();

        // Smooths `v` from one end to the other and back
        let smooth_both_ways = |v: &mut [f64]| {
            let mut prev = v[0];
            for x in v[1..].iter_mut() { *x = prev * (1.0 - alpha_velocity) + *x * alpha_velocity; prev = *x; }
            for x in v[..n - 1].iter_mut().rev() { *x = prev * (1.0 - alpha_velocity) + *x * alpha_velocity; prev = *x; }
        };
        let max_of = |v: &[f64]| v.par_iter().with_min_len(PIECE).copied().fold(|| 0.0f64, |m, x| if x > m { x } else { m }).reduce(|| 0.0, |m, x| if x > m { x } else { m });

        // Calculate velocity, the first one is 0
        let mut velocity: Vec<f64> = (0..n).into_par_iter().with_min_len(PIECE).map(|i| if i == 0 { 0.0 } else { (raw[i - 1].inverse() * raw[i]).angle() * rad_to_deg_per_sec }).collect();
        smooth_both_ways(&mut velocity);

        // Normalize velocity
        let of_frame = compute_params.camera_diagonal_fovs.len() != 1 || !compute_params.smoothing_fov_limit_per_frame.is_empty();
        let max_velocity = |i: usize| {
            let frame = if of_frame { compute_params.frame_at_timestamp(times[i] as f64 / 1000.0) as usize } else { 0 };
            let mut fov_ratio = if compute_params.camera_diagonal_fovs.len() == 1 {
                compute_params.camera_diagonal_fovs[0] / FOV_REFERENCE
            } else {
                compute_params.camera_diagonal_fovs.get(frame).map(|x| *x / FOV_REFERENCE).unwrap_or(1.0)
            };
            if let Some(fov_limit_ratio) = compute_params.smoothing_fov_limit_per_frame.get(frame) { fov_ratio *= *fov_limit_ratio; }
            let mut max_velocity = MAX_VELOCITY;
            max_velocity *= smoothness.at(i) * fov_ratio;
            // Doing this to get similar max zoom as without second pass
            if self.second_pass { max_velocity *= 0.5; }
            max_velocity
        };
        if of_frame || smoothness.steady().is_none() {
            velocity.par_iter_mut().with_min_len(PIECE).enumerate().for_each(|(i, v)| *v /= max_velocity(i));
        } else {
            let max_velocity = max_velocity(0);
            for v in velocity.iter_mut() { *v /= max_velocity; }
        }

        // Plain 3D smoothing with varying alpha, forward and back
        let step = |q: &mut Quat64, x: &mut Quat64, val: f64| { *q = slerp_toward(q, x, val.min(1.0)); *x = *q; };
        let mut smoothed = raw.to_vec();
        let val = |i: usize| { let ratio = velocity[i]; alpha_smoothness.at(i) * (1.0 - ratio) + alpha_0_1s.at(i) * ratio };
        let mut q = smoothed[0];
        for (i, x) in smoothed.iter_mut().enumerate() { step(&mut q, x, val(i)); }
        for (i, x) in smoothed.iter_mut().enumerate().rev() { step(&mut q, x, val(i)); }

        if self.second_pass {
            // Calculate distance, normalize it and discard under 0.5
            let mut distance: Vec<f64> = raw.par_iter().with_min_len(PIECE).zip(&smoothed).map(|(x, s)| (x.inverse() * s).angle()).collect();
            let max_distance = max_of(&distance);
            for x in distance.iter_mut() { *x /= max_distance; if *x < 0.5 { *x = 0.0; } }
            smooth_both_ways(&mut distance);
            // Normalize distance and change range to 0.5 - 1.0
            let max_distance = max_of(&distance);
            for x in distance.iter_mut() { *x /= max_distance; *x = (*x + 1.0) / 2.0; }

            // Plain 3D smoothing with varying alpha, forward and back
            let val = |i: usize| { let (vel, dist) = (velocity[i], distance[i]); alpha_smoothness.at(i) * (1.0 - vel * dist) + alpha_0_1s.at(i) * vel * dist };
            let mut q = smoothed[0];
            for (i, x) in smoothed.iter_mut().enumerate() { step(&mut q, x, val(i)); }
            for (i, x) in smoothed.iter_mut().enumerate().rev() { step(&mut q, x, val(i)); }
        }
        TimeQuat::from_sorted(times.to_vec(), smoothed).unwrap_or_else(|| quats.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings the same all through give what the same settings at every orientation do, and so do a host's that aren't
    /// keyframed (`KeyframeManager::steady_value`)
    #[test]
    fn a_steady_smoothing_is_the_one_of_keyframes() {
        let quats: TimeQuat = (0..20_000i64).map(|i| {
            let t = i as f64 / 2000.0;
            (i * 500 + (i * 7919) % 100, Quat64::from_euler_angles((t * 3.1).sin() * 0.05 + (t * 47.0).sin() * 0.002, (t * 0.7).cos() * 0.3, t * 0.11 + (t * 31.0).cos() * 0.001))
        }).collect();
        for (second_pass, limits, speed) in [(true, vec![], 1.0), (true, vec![0.5, 0.7, 1.0, 0.9], 1.0), (false, vec![], 1.0), (true, vec![], 1.7)] {
            let alg = DefaultAlgo { second_pass, smoothness: 0.6, ..Default::default() };
            let mut params = ComputeParams::default();
            params.scaled_fps = 50.0;
            params.camera_diagonal_fovs = vec![84.0];
            params.smoothing_fov_limit_per_frame = limits;
            params.video_speed_affects_smoothing = true;
            params.video_speed = speed;
            let steady = alg.smooth(&quats, 10_000.0, &params);
            // Two keyframes of the same value: any time's is asked for
            for (typ, v) in [(KeyframeType::VideoSpeed, speed), (KeyframeType::SmoothingParamSmoothness, 0.6)] {
                params.keyframes.set(&typ, 0, v);
                params.keyframes.set(&typ, 5_000_000, v);
                assert!(params.keyframes.steady_value(&typ).is_none());
            }
            let keyframed = alg.smooth(&quats, 10_000.0, &params);
            params.keyframes.clear();
            params.keyframes.set_custom_provider(move |_, typ, _| match typ { KeyframeType::VideoSpeed => Some(speed), KeyframeType::SmoothingParamSmoothness => Some(0.6), _ => None });
            assert!(params.keyframes.steady_value(&KeyframeType::VideoSpeed).is_none());
            let asked = alg.smooth(&quats, 10_000.0, &params);
            params.keyframes.set_custom_steady(move |_, typ| Some(match typ { KeyframeType::VideoSpeed => Some(speed), KeyframeType::SmoothingParamSmoothness => Some(0.6), _ => None }));
            assert_eq!(params.keyframes.steady_value(&KeyframeType::VideoSpeed), Some(Some(speed)));
            let hosts = alg.smooth(&quats, 10_000.0, &params);
            assert!(steady != quats && steady.len() == quats.len());
            for other in [keyframed, asked, hosts] {
                assert!(steady.times() == other.times());
                for (a, b) in steady.values().zip(other.values()) { assert!(a.angle_to(b) < 1e-12); }
            }
        }
    }
}
