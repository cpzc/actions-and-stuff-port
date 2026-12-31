//! `math.*`. Angles are degrees, as in Bedrock.

use super::eval::Host;
use std::f64::consts::PI;

fn arg(a: &[f64], i: usize) -> f64 {
    a.get(i).copied().unwrap_or(0.0)
}

fn wrap_angle(a: f64) -> f64 {
    let mut a = (a + 180.0) % 360.0;
    if a < 0.0 {
        a += 360.0;
    }
    a - 180.0
}

pub fn call(name: &str, a: &[f64], host: &mut dyn Host) -> f64 {
    let x = arg(a, 0);
    let y = arg(a, 1);
    let z = arg(a, 2);
    match name {
        "abs" => x.abs(),
        "acos" => x.clamp(-1.0, 1.0).acos().to_degrees(),
        "asin" => x.clamp(-1.0, 1.0).asin().to_degrees(),
        "atan" => x.atan().to_degrees(),
        "atan2" => x.atan2(y).to_degrees(),
        "ceil" => x.ceil(),
        "clamp" => {
            if y > z {
                x.clamp(z, y)
            } else {
                x.clamp(y, z)
            }
        }
        "cos" => x.to_radians().cos(),
        "sin" => x.to_radians().sin(),
        "copy_sign" => x.abs().copysign(y),
        "exp" => x.exp(),
        "floor" => x.floor(),
        "hermite_blend" => 3.0 * x * x - 2.0 * x * x * x,
        "lerp" => x + (y - x) * z,
        "inverse_lerp" => {
            if (y - x).abs() < f64::EPSILON {
                0.0
            } else {
                (z - x) / (y - x)
            }
        }
        "lerprotate" => {
            let d = wrap_angle(y - x);
            x + d * z
        }
        "ln" => {
            if x > 0.0 {
                x.ln()
            } else {
                0.0
            }
        }
        "max" => x.max(y),
        "min" => x.min(y),
        "min_angle" => wrap_angle(x),
        "mod" => {
            if y == 0.0 {
                0.0
            } else {
                x % y
            }
        }
        "pi" => PI,
        "pow" => x.powf(y),
        "random" => x + (y - x) * host.random(),
        "random_integer" => {
            let (lo, hi) = (x.round(), y.round());
            (lo + ((hi - lo + 1.0) * host.random()).floor()).min(hi)
        }
        "die_roll" => {
            let mut s = 0.0;
            for _ in 0..(x as i64).clamp(0, 1024) {
                s += y + (z - y) * host.random();
            }
            s
        }
        "die_roll_integer" => {
            let mut s = 0.0;
            for _ in 0..(x as i64).clamp(0, 1024) {
                s += (y + ((z - y + 1.0) * host.random()).floor()).min(z);
            }
            s
        }
        "round" => x.round(),
        "sign" => {
            if x >= 0.0 {
                1.0
            } else {
                -1.0
            }
        }
        "sqrt" => {
            if x >= 0.0 {
                x.sqrt()
            } else {
                0.0
            }
        }
        "trunc" => x.trunc(),
        _ if name.starts_with("ease_") => x + (y - x) * ease(&name[5..], z.clamp(0.0, 1.0)),
        _ => 0.0,
    }
}

fn ease(kind: &str, t: f64) -> f64 {
    let (mode, curve) = if let Some(c) = kind.strip_prefix("in_out_") {
        (2, c)
    } else if let Some(c) = kind.strip_prefix("in_") {
        (0, c)
    } else if let Some(c) = kind.strip_prefix("out_") {
        (1, c)
    } else {
        return t;
    };
    let f_in = |t: f64| -> f64 {
        match curve {
            "quad" => t * t,
            "cubic" => t * t * t,
            "quart" => t.powi(4),
            "quint" => t.powi(5),
            "sine" => 1.0 - (t * PI / 2.0).cos(),
            "expo" => {
                if t == 0.0 {
                    0.0
                } else {
                    2f64.powf(10.0 * t - 10.0)
                }
            }
            "circ" => 1.0 - (1.0 - t * t).max(0.0).sqrt(),
            "back" => {
                // The in-out curve overshoots further, as each half runs twice as fast.
                let c1 = if mode == 2 { 1.70158 * 1.525 } else { 1.70158 };
                (c1 + 1.0) * t * t * t - c1 * t * t
            }
            "elastic" => {
                if t == 0.0 || t == 1.0 {
                    t
                } else {
                    -(2f64.powf(10.0 * t - 10.0)) * ((t * 10.0 - 10.75) * (2.0 * PI / 3.0)).sin()
                }
            }
            "bounce" => 1.0 - bounce_out(1.0 - t),
            _ => t,
        }
    };
    match mode {
        0 => f_in(t),
        1 => 1.0 - f_in(1.0 - t),
        _ => {
            if t < 0.5 {
                f_in(2.0 * t) / 2.0
            } else {
                1.0 - f_in(2.0 - 2.0 * t) / 2.0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ease;

    #[test]
    fn eases_meet_their_ends() {
        for k in ["in_back", "out_back", "in_out_back", "in_out_cubic", "in_out_sine"] {
            assert!(ease(k, 0.0).abs() < 1e-9 && (ease(k, 1.0) - 1.0).abs() < 1e-9, "{k}");
        }
        assert!((ease("in_out_back", 0.5) - 0.5).abs() < 1e-9);
        // Its furthest pull back.
        assert!((ease("in_out_back", 0.25) + 0.0996818).abs() < 1e-6);
    }
}

fn bounce_out(t: f64) -> f64 {
    let (n1, d1) = (7.5625, 2.75);
    if t < 1.0 / d1 {
        n1 * t * t
    } else if t < 2.0 / d1 {
        let t = t - 1.5 / d1;
        n1 * t * t + 0.75
    } else if t < 2.5 / d1 {
        let t = t - 2.25 / d1;
        n1 * t * t + 0.9375
    } else {
        let t = t - 2.625 / d1;
        n1 * t * t + 0.984375
    }
}
