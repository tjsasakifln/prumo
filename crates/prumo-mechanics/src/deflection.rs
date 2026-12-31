//! Deflections by double integration of the curvature (PRU-037).
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanSupport {
    /// Deflection measured from the chord between the two ends.
    BothEnds,
    /// Fixed at the start, free at the end.
    StartOnly,
    EndOnly,
}

/// Deflection at each position from `w'' = −κ`, exact for a curvature that is
/// linear between positions.
pub fn integrate(x: &[f64], curvature: &[f64], support: SpanSupport) -> Vec<f64> {
    if support == SpanSupport::EndOnly {
        let l = x.last().copied().unwrap_or(0.0);
        let rx: Vec<f64> = x.iter().rev().map(|v| l - v).collect();
        let rk: Vec<f64> = curvature.iter().rev().copied().collect();
        let mut w = integrate(&rx, &rk, SpanSupport::StartOnly);
        w.reverse();
        return w;
    }
    let (mut slope, mut w) = (0.0, vec![0.0; x.len()]);
    for i in 1..x.len() {
        let h = x[i] - x[i - 1];
        let (a, b) = (-curvature[i - 1], -curvature[i]);
        w[i] = w[i - 1] + slope * h + h * h * (2.0 * a + b) / 6.0;
        slope += h * (a + b) / 2.0;
    }
    if support == SpanSupport::BothEnds {
        let (l, end) = (
            x.last().copied().unwrap_or(1.0),
            w.last().copied().unwrap_or(0.0),
        );
        for (w, x) in w.iter_mut().zip(x) {
            *w -= end * x / l;
        }
    }
    w
}

/// Values between stations from the values and slopes (cubic Hermite):
/// `parts` equal intervals per station interval.
pub fn refine(x: &[f64], value: &[f64], slope: &[f64], parts: usize) -> (Vec<f64>, Vec<f64>) {
    let (mut xs, mut vs) = (vec![x[0]], vec![value[0]]);
    for i in 1..x.len() {
        let h = x[i] - x[i - 1];
        if h <= 0.0 {
            // Two values at the same position: a concentrated moment.
            xs.push(x[i]);
            vs.push(value[i]);
            continue;
        }
        for k in 1..=parts {
            let t = k as f64 / parts as f64;
            let (t2, t3) = (t * t, t * t * t);
            xs.push(x[i - 1] + h * t);
            vs.push(
                (2.0 * t3 - 3.0 * t2 + 1.0) * value[i - 1]
                    + (t3 - 2.0 * t2 + t) * h * slope[i - 1]
                    + (3.0 * t2 - 2.0 * t3) * value[i]
                    + (t3 - t2) * h * slope[i],
            );
        }
    }
    (xs, vs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// q·L⁴: 5/384 biapoiada, 1/8 em balanço.
    #[test]
    fn uniform_load_matches_the_closed_forms() {
        let n = 10;
        let x: Vec<f64> = (0..=n).map(|i| 6.0 * f64::from(i) / f64::from(n)).collect();
        let m: Vec<f64> = x.iter().map(|x| x * (6.0 - x) / 2.0).collect();
        let v: Vec<f64> = x.iter().map(|x| 3.0 - x).collect();
        let (xs, ms) = refine(&x, &m, &v, 16);
        let w = integrate(&xs, &ms, SpanSupport::BothEnds);
        let exact = 5.0 * 6.0_f64.powi(4) / 384.0;
        assert!((w[80] - exact).abs() < 5e-5 * exact, "{} {exact}", w[80]);
        let hog: Vec<f64> = x.iter().map(|x| -(6.0 - x).powi(2) / 2.0).collect();
        let slope: Vec<f64> = x.iter().map(|x| 6.0 - x).collect();
        let (xs, ms) = refine(&x, &hog, &slope, 16);
        let w = integrate(&xs, &ms, SpanSupport::StartOnly);
        let exact = 6.0_f64.powi(4) / 8.0;
        assert!((w[160] - exact).abs() < 5e-5 * exact);
        let mut mirrored = ms.clone();
        mirrored.reverse();
        let e = integrate(&xs, &mirrored, SpanSupport::EndOnly);
        assert!((e[0] - w[160]).abs() < 1e-9);
    }
}
