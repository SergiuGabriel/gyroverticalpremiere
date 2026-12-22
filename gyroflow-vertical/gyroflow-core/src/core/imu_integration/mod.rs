// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2021-2022 Adrian <adrian.eddy at gmail>

mod complementary_v2;
mod complementary;
mod vqf;
pub mod gyro_bias;

use nalgebra::*;
use super::gyro_source::{TimeIMU, Quat64, TimeQuat};
use ahrs::{Ahrs, Madgwick, Mahony};
use gyro_bias::GyroBias;

// TODO: Magnetometer calculations are disabled in Complementary and VQF. Figure out what's wrong and enable them

pub trait GyroIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat;
}

pub struct QuaternionConverter { }
pub struct ComplementaryIntegrator { }
pub struct VQFIntegrator { }
pub struct SimpleGyroIntegrator { }
pub struct SimpleGyroAccelIntegrator { }
pub struct MahonyIntegrator { }
pub struct MadgwickIntegrator { }

// const RAD2DEG: f64 = 180.0 / std::f64::consts::PI;
const DEG2RAD: f64 = std::f64::consts::PI / 180.0;

impl QuaternionConverter {
    pub fn convert(method: i32, org_quaternions: &TimeQuat, image_orientations: &TimeQuat, imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        let integrated_quats = match method {
            0 => ComplementaryIntegrator  ::integrate(imu_data, duration_ms),
            1 => VQFIntegrator            ::integrate(imu_data, duration_ms),
            2 => SimpleGyroAccelIntegrator::integrate(imu_data, duration_ms),
            3 => MahonyIntegrator         ::integrate(imu_data, duration_ms),
            4 => MadgwickIntegrator       ::integrate(imu_data, duration_ms),
            _ => VQFIntegrator            ::integrate(imu_data, duration_ms),
        };
        let mut boost = 1;
        let mut ret = TimeQuat::new();
        let mut corr_sm = UnitQuaternion::identity();
        for (&org_ts, &org_quat) in org_quaternions {
            let n_quat  =   integrated_quats.range(org_ts..).next().map(|x| *x.1).unwrap_or(UnitQuaternion::identity());
            let io_quat = image_orientations.range(org_ts..).next().map(|x| *x.1).unwrap_or(UnitQuaternion::identity());
            let corr = n_quat * (org_quat * io_quat.inverse()).inverse();
            corr_sm = corr_sm.slerp(&corr, if boost > 0 { boost -= 1; 1.0 } else { 0.005 });
            ret.insert(org_ts, corr_sm * org_quat);
        }
        ret
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

use complementary_v2::ComplementaryFilterV2;

impl GyroIntegrator for ComplementaryIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        if imu_data.is_empty() { return TimeQuat::new(); }
        let mut quats = TimeQuat::new();
        let sample_time_ms = duration_ms / imu_data.len() as f64;

        let mut f = ComplementaryFilterV2::default();
        // Limit initial settle time for short videos
        f.set_initial_settle_time((duration_ms / 1000.0 * 0.05).min(2.0));
        //f.set_orientation(init_pos_q.scalar(), -init_pos_q.vector()[0], -init_pos_q.vector()[1], -init_pos_q.vector()[2]);
        let bias = GyroBias::estimate(imu_data);
        let mut counter = 0;
        let mut prev_time = imu_data[0].timestamp_ms - sample_time_ms;
        for v in imu_data {
            if let Some(g) = v.gyro.as_ref() {
                let g = &GyroBias::remove(bias.as_ref(), v.timestamp_ms, g);
                let mut a = v.accl.unwrap_or_default();
                if a[0].abs() == 0.0 && a[1].abs() == 0.0 && a[2].abs() == 0.0 { a[0] += 0.0000001; }
                let acc = Vector3::new(-a[1], a[0], a[2]);
                // log::info!("acc norm: {}", acc.norm());

                /*if let Some(m) = v.magn.as_ref() {
                    if let Some(magn) = Vector3::new(-m[1], m[0], m[2]).try_normalize(0.0) {
                        f.update_mag(acc[0], acc[1], acc[2],
                            -g[1] * DEG2RAD, g[0] * DEG2RAD, g[2] * DEG2RAD,
                            magn[0], magn[1], magn[2],
                            (v.timestamp_ms - prev_time) / 1000.0);
                    }
                } else */{
                    counter += 1;
                    if counter % 20 == 0 {
                        //println!("{:?}, {:?}, {:?}, {:?}, {:?}, {:?}, {:?}", v.timestamp_ms, acc[0], acc[1], acc[2], -g[1] * DEG2RAD, g[0] * DEG2RAD, g[2] * DEG2RAD);
                    }
                    f.update(acc[0], acc[1], acc[2],
                        -g[1] * DEG2RAD, g[0] * DEG2RAD, g[2] * DEG2RAD,
                        (v.timestamp_ms - prev_time) / 1000.0);
                }
                let x = f.get_orientation();
                quats.insert((v.timestamp_ms * 1000.0) as i64, Quat64::from_quaternion(Quaternion::from_parts(x.0, Vector3::new(x.1, x.2, x.3))));

                prev_time = v.timestamp_ms;
            }
        }

        quats
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

impl GyroIntegrator for VQFIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        Self::integrate_with_bias(imu_data, duration_ms, GyroBias::estimate(imu_data).as_ref())
    }
}
impl VQFIntegrator {
    /// `bias` is removed from the gyro samples first, VQF then estimates what's left
    pub fn integrate_with_bias(imu_data: &[TimeIMU], duration_ms: f64, bias: Option<&GyroBias>) -> TimeQuat {
        use rayon::prelude::*;
        if imu_data.is_empty() { return TimeQuat::new(); }
        let sample_time = duration_ms / (imu_data.len() * 1000) as f64;

        // 6D: gyro + accelerometer only. The magnetometer, when there's one, isn't used
        let (gyr, acc): (Vec<[f64; 3]>, Vec<[f64; 3]>) = imu_data.par_iter().with_min_len(4096).map(|v| {
            let g = v.gyro.map(|g| GyroBias::remove(bias, v.timestamp_ms, &g)).unwrap_or_default();
            // zero acc (default) is ignored by VQF
            let a = v.accl.unwrap_or_default();
            ([-g[1] * DEG2RAD, g[0] * DEG2RAD, g[2] * DEG2RAD], [-a[1], a[0], a[2]])
        }).unzip();

        // Tweak parameters here, see parameter descriptions: https://github.com/dlaidig/vqf/blob/main/vqf/cpp/vqf.hpp#L37
        let params = vqf::VQFParams {
            tau_acc: 40.0,
            tau_mag: 40.0,
            ..Default::default()
        };
        let quat = vqf::offline_vqf_6d(&gyr, &acc, sample_time, params);
        drop(gyr); drop(acc);
        imu_data.iter().zip(quat).map(|(v, q)| ((v.timestamp_ms * 1000.0) as i64, Quat64::from_quaternion(Quaternion::from_parts(q[0], Vector3::new(q[1], q[2], q[3]))))).collect()
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

impl GyroIntegrator for SimpleGyroIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        if imu_data.is_empty() { return TimeQuat::new(); }
        let mut quats = TimeQuat::new();
        let mut orientation = UnitQuaternion::from_euler_angles(std::f64::consts::FRAC_PI_2, 0.0, 0.0);

        let sample_time_ms = duration_ms / imu_data.len() as f64;
        let mut prev_time = imu_data[0].timestamp_ms - sample_time_ms;

        for v in imu_data {
            if let Some(g) = v.gyro.as_ref() {
                let omega = Vector3::new(-g[1], g[0], g[2]) * (std::f64::consts::PI / 180.0);

                // calculate rotation quaternion
                let dt = (v.timestamp_ms - prev_time) / 1000.0;
                let delta_q = UnitQuaternion::from_scaled_axis(omega * dt);

                // rotate orientation by this quaternion
                orientation = Quat64::from_quaternion(orientation.quaternion() * delta_q.quaternion());

                quats.insert((v.timestamp_ms * 1000.0) as i64, orientation);

                prev_time = v.timestamp_ms;
            }
        }

        quats
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

impl GyroIntegrator for SimpleGyroAccelIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        if imu_data.is_empty() { return TimeQuat::new(); }
        let mut quats = TimeQuat::new();
        let mut orientation = UnitQuaternion::from_euler_angles(std::f64::consts::FRAC_PI_2, 0.0, 0.0);

        let sample_time_ms = duration_ms / imu_data.len() as f64;
        let mut prev_time = imu_data[0].timestamp_ms - sample_time_ms;
        let start_time = prev_time;
        let bias = GyroBias::estimate(imu_data);

        for v in imu_data {
            if let Some(g) = v.gyro.as_ref() {
                let g = &GyroBias::remove(bias.as_ref(), v.timestamp_ms, g);
                let mut omega = Vector3::new(-g[1], g[0], g[2]) * (std::f64::consts::PI / 180.0);

                let a = v.accl.unwrap_or_default();
                let acc = Vector3::new(-a[1], a[0], a[2]).try_normalize(0.0).unwrap_or_default();
                let g = acc.norm();
                if (0.9..1.1).contains(&g) {
                    let acc_world_vec = orientation * acc;
                    let correction_world = acc_world_vec.cross(&Vector3::new(0.0, 0.0, 1.0));

                    // high weight for first 1.5s to "lock" it
                    let weight = if v.timestamp_ms - start_time < 15000.0 { 10.0 } else { 0.6 };
                    let correction_body = weight * (orientation.conjugate() * correction_world);
                    omega += correction_body;
                }

                // calculate rotation quaternion
                let dt = (v.timestamp_ms - prev_time) / 1000.0;
                let delta_q = UnitQuaternion::from_scaled_axis(omega * dt);

                // rotate orientation by this quaternion
                orientation = Quat64::from_quaternion(orientation.quaternion() * delta_q.quaternion());

                quats.insert((v.timestamp_ms * 1000.0) as i64, orientation);

                prev_time = v.timestamp_ms;
            }
        }

        quats
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

impl GyroIntegrator for MahonyIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        if imu_data.is_empty() { return TimeQuat::new(); }

        let mut quats = TimeQuat::new();
        let init_pos = UnitQuaternion::from_euler_angles(std::f64::consts::FRAC_PI_2, 0.0, 0.0);
        let sample_time_s = duration_ms / 1000.0 / imu_data.len() as f64;

        let mut ahrs = Mahony::new_with_quat(sample_time_s, 0.5, 0.0, init_pos);
        let bias = GyroBias::estimate(imu_data);
        let mut prev_time = imu_data[0].timestamp_ms - sample_time_s;
        for v in imu_data {
            if let Some(g) = v.gyro.as_ref() {
                let g = &GyroBias::remove(bias.as_ref(), v.timestamp_ms, g);
                let gyro = Vector3::new(-g[1], g[0], g[2]) * (std::f64::consts::PI / 180.0);
                let mut a = v.accl.unwrap_or_default();
                if a[0].abs() == 0.0 && a[1].abs() == 0.0 && a[2].abs() == 0.0 { a[0] += 0.0000001; }
                let accl = Vector3::new(-a[1], a[0], a[2]);

                *ahrs.sample_period_mut() = (v.timestamp_ms - prev_time) / 1000.0;

                if let Some(m) = v.magn.as_ref() {
                    let magn = Vector3::new(-m[1], m[0], m[2]);

                    match ahrs.update(&gyro, &accl, &magn) {
                        Ok(quat) => { quats.insert((v.timestamp_ms * 1000.0) as i64, *quat); },
                        Err(e) => log::warn!("Invalid data! {:?} Gyro: [{}, {}, {}] Accel: [{}, {}, {}] Magn: [{}, {}, {}]", e, gyro[0], gyro[1], gyro[2], accl[0], accl[1], accl[2], magn[0], magn[1], magn[2])
                    }
                } else {
                    match ahrs.update_imu(&gyro, &accl) {
                        Ok(quat) => { quats.insert((v.timestamp_ms * 1000.0) as i64, *quat); },
                        Err(e) => log::warn!("Invalid data! {:?} Gyro: [{}, {}, {}] Accel: [{}, {}, {}]", e, gyro[0], gyro[1], gyro[2], accl[0], accl[1], accl[2])
                    }
                }
                prev_time = v.timestamp_ms;
            }
        }

        quats
    }
}

///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////
///////////////////////////////////////////////////////////////////////////////

impl GyroIntegrator for MadgwickIntegrator {
    fn integrate(imu_data: &[TimeIMU], duration_ms: f64) -> TimeQuat {
        if imu_data.is_empty() { return TimeQuat::new(); }

        let mut quats = TimeQuat::new();
        let init_pos = UnitQuaternion::from_euler_angles(std::f64::consts::FRAC_PI_2, 0.0, 0.0);
        let sample_time_s = duration_ms / 1000.0 / imu_data.len() as f64;

        let mut ahrs = Madgwick::new_with_quat(sample_time_s, 0.02, init_pos);
        let bias = GyroBias::estimate(imu_data);
        let mut prev_time = imu_data[0].timestamp_ms - sample_time_s;
        for v in imu_data {
            if let Some(g) = v.gyro.as_ref() {
                let g = &GyroBias::remove(bias.as_ref(), v.timestamp_ms, g);
                let gyro = Vector3::new(-g[1], g[0], g[2]) * (std::f64::consts::PI / 180.0);
                let mut a = v.accl.unwrap_or_default();
                if a[0].abs() == 0.0 && a[1].abs() == 0.0 && a[2].abs() == 0.0 { a[0] += 0.0000001; }
                let accl = Vector3::new(-a[1], a[0], a[2]);

                *ahrs.sample_period_mut() = (v.timestamp_ms - prev_time) / 1000.0;

                if let Some(m) = v.magn.as_ref() {
                    let magn = Vector3::new(-m[1], m[0], m[2]);

                    match ahrs.update(&gyro, &accl, &magn) {
                        Ok(quat) => { quats.insert((v.timestamp_ms * 1000.0) as i64, *quat); },
                        Err(e) => log::warn!("Invalid data! {:?} Gyro: [{}, {}, {}] Accel: [{}, {}, {}] Magn: [{}, {}, {}]", e, gyro[0], gyro[1], gyro[2], accl[0], accl[1], accl[2], magn[0], magn[1], magn[2])
                    }
                } else {
                    match ahrs.update_imu(&gyro, &accl) {
                        Ok(quat) => { quats.insert((v.timestamp_ms * 1000.0) as i64, *quat); },
                        Err(e) => log::warn!("Invalid data! {:?} Gyro: [{}, {}, {}] Accel: [{}, {}, {}]", e, gyro[0], gyro[1], gyro[2], accl[0], accl[1], accl[2])
                    }
                }
                prev_time = v.timestamp_ms;
            }
        }

        quats
    }
}
