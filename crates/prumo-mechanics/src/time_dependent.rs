//! Declared laws of ageing, creep and shrinkage (PRU-030). They are data of the
//! project with their origin; no design code value is bundled.
use crate::declared::{ValueOrigin, text};
use serde::{Deserialize, Serialize};

pub const MAX_TABLE_POINTS: usize = 200;

/// Fraction of the final value reached after a time (days).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Development {
    /// 1 − exp(−t/τ).
    Exponential { time_constant_days: f64 },
    /// (t/(h + t))^n.
    Hyperbolic { half_time_days: f64, exponent: f64 },
}

impl Development {
    pub fn at(self, days: f64) -> f64 {
        let t = days.max(0.0);
        match self {
            Self::Exponential { time_constant_days } => -(-t / time_constant_days).exp_m1(),
            Self::Hyperbolic {
                half_time_days,
                exponent,
            } => (t / (half_time_days + t)).powf(exponent),
        }
    }
    fn valid(self) -> bool {
        let p = |v: f64| v.is_finite() && v > 0.0;
        match self {
            Self::Exponential { time_constant_days } => p(time_constant_days),
            Self::Hyperbolic {
                half_time_days,
                exponent,
            } => p(half_time_days) && p(exponent) && exponent <= 10.0,
        }
    }
}

/// φ(t, t′) = φ∞·β(t′)·g(t − t′), referred to `reference_modulus_pa`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreepLaw {
    pub reference_modulus_pa: f64,
    pub final_coefficient: f64,
    /// `[age at loading (days), β]`, linear between points and constant beyond
    /// the last one.
    pub age_factor: Vec<[f64; 2]>,
    pub development: Development,
}

/// Free strain ε∞·g(age − start), negative for shortening.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShrinkageLaw {
    pub final_strain: f64,
    pub start_age_days: f64,
    pub development: Development,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeDependentLaw {
    pub id: String,
    /// `[age (days), E (Pa)]`, linear between points and constant beyond the
    /// last one. An age before the first point is refused.
    pub modulus: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creep: Option<CreepLaw>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrinkage: Option<ShrinkageLaw>,
    pub origin: ValueOrigin,
}

fn table(points: &[[f64; 2]], x: f64) -> f64 {
    let last = points[points.len() - 1];
    if x >= last[0] {
        return last[1];
    }
    if x <= points[0][0] {
        return points[0][1];
    }
    let k = points.partition_point(|p| p[0] <= x);
    let (a, b) = (points[k - 1], points[k]);
    a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])
}

impl TimeDependentLaw {
    pub fn modulus_at(&self, age: f64) -> f64 {
        table(&self.modulus, age)
    }
    /// Strain at age `t` of a unit stress applied at age `s`.
    pub fn compliance(&self, t: f64, s: f64) -> f64 {
        let creep = self.creep.as_ref().map_or(0.0, |c| {
            c.final_coefficient * table(&c.age_factor, s) * c.development.at(t - s)
                / c.reference_modulus_pa
        });
        1.0 / self.modulus_at(s) + creep
    }
    pub fn shrinkage_at(&self, age: f64) -> f64 {
        self.shrinkage.as_ref().map_or(0.0, |s| {
            s.final_strain * s.development.at(age - s.start_age_days)
        })
    }
    pub fn error(&self) -> Option<String> {
        let positive = |v: f64| v.is_finite() && v > 0.0;
        let ordered = |points: &[[f64; 2]]| {
            !points.is_empty()
                && points.len() <= MAX_TABLE_POINTS
                && points
                    .iter()
                    .all(|p| p[0].is_finite() && p[0] >= 0.0 && positive(p[1]))
                && points.windows(2).all(|w| w[1][0] > w[0][0])
        };
        if !text(&self.id, 128) {
            return Some("identificador vazio ou longo".into());
        }
        if !self.origin.stated() {
            return Some("informe fonte e justificativa da lei".into());
        }
        if !ordered(&self.modulus) {
            return Some("módulo: pontos com idade crescente e valores positivos".into());
        }
        if let Some(c) = &self.creep
            && (!positive(c.reference_modulus_pa)
                || !c.final_coefficient.is_finite()
                || !(0.0..=20.0).contains(&c.final_coefficient)
                || !ordered(&c.age_factor)
                || !c.development.valid())
        {
            return Some("fluência: parâmetros fora do domínio".into());
        }
        if let Some(s) = &self.shrinkage
            && (!s.final_strain.is_finite()
                || s.final_strain.abs() > 0.05
                || !s.start_age_days.is_finite()
                || s.start_age_days < 0.0
                || !s.development.valid())
        {
            return Some("retração: parâmetros fora do domínio".into());
        }
        None
    }
}
