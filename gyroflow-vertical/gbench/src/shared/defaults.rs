use gyroflow_plugin_base::{ preload::SnapshotParams, GyroflowPluginParams, Params };
fn param(name: &str) -> Params { serde_json::from_value(serde_json::Value::String(name.into())).unwrap() }
pub fn defaults(path: &str, size: (usize, usize), id: &str) -> SnapshotParams {
    let env = |n: &str, v: f64| std::env::var(n).ok().and_then(|x| x.parse().ok()).unwrap_or(v);
    let mut p = SnapshotParams::default();
    for (n, v) in [("Fov", 1.0), ("Smoothness", env("SMOOTH", 50.0)), ("ZoomLimit", env("MAXZOOM", 130.0)), ("LensCorrectionStrength", env("LENS", 100.0)), ("HorizonLockAmount", env("HORIZON", 0.0)), ("HorizonLockRoll", 0.0),
        ("AdditionalPitch", 0.0), ("AdditionalYaw", 0.0), ("Rotation", 0.0), ("InputRotation", 0.0), ("VideoSpeed", 100.0), ("OutputWidth", size.0 as f64), ("OutputHeight", size.1 as f64), ("FusionStartFrame", 0.0), ("SequenceRotation", 0.0)] { p.set_f64(param(n), v).unwrap(); }
    for (n, v) in [("DisableStretch", false), ("UseGyroflowsKeyframes", false), ("StabilizationSpeedRamp", true), ("ToggleOverview", false), ("DontDrawOutside", false), ("IncludeProjectData", false)] { p.set_bool(param(n), v).unwrap(); }
    for (n, v) in [("IntegrationMethod", 2), ("Interpolation", 0)] { p.set_i32(param(n), v).unwrap(); }
    for (n, v) in [("InstanceId", id), ("ProjectPath", path), ("ProjectData", ""), ("EmbeddedLensProfile", ""), ("EmbeddedPreset", ""), ("LoadedProject", ""), ("LoadedPreset", ""), ("LoadedLens", ""), ("Status", "")] { p.set_string(param(n), v).unwrap(); }
    p
}
