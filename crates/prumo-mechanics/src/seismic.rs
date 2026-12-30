//! Seismic action (PRU-035): declared spectrum, equivalent static forces,
//! admissibility of the method, regularity and drifts.
//!
//! Every parameter, limit and classification boundary is declared with its
//! place in the standard. A reduced force never removes the ductility
//! requirements: they come back as pending items in every result.
use crate::declared::{Coefficient, Refusal, ValueOrigin, refusal, text};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_STOREYS: usize = 300;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeismicMethod {
    EquivalentStatic,
    ResponseSpectrum,
    TimeHistory,
}

/// Elastic design spectrum: linear from `ground` at T = 0 to the plateau at
/// `plateau_start_s`, constant to `plateau_end_s`, then ∝ 1/T and, after
/// `displacement_start_s`, ∝ 1/T². Accelerations in m/s².
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesignSpectrum {
    pub ground: Coefficient,
    pub plateau: Coefficient,
    pub plateau_start_s: Coefficient,
    pub plateau_end_s: Coefficient,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement_start_s: Option<Coefficient>,
}

impl DesignSpectrum {
    pub fn at(&self, period: f64) -> f64 {
        let (a, p) = (self.ground.value, self.plateau.value);
        let (t1, t2) = (self.plateau_start_s.value, self.plateau_end_s.value);
        let t3 = self
            .displacement_start_s
            .as_ref()
            .map_or(f64::INFINITY, |c| c.value);
        if period < t1 {
            a + (p - a) * period / t1
        } else if period <= t2 {
            p
        } else if period <= t3 {
            p * t2 / period
        } else {
            p * t2 * t3 / (period * period)
        }
    }

    /// Points for the modal analysis, which is linear between them: corners
    /// and a geometric sequence fine enough for 1/T.
    pub fn points(&self, factor: f64, longest: f64) -> Vec<[f64; 2]> {
        let mut t = vec![0.0, self.plateau_start_s.value, self.plateau_end_s.value];
        t.extend(self.displacement_start_s.as_ref().map(|c| c.value));
        let mut x = self.plateau_end_s.value;
        while x < longest {
            x *= 1.01;
            t.push(x);
        }
        t.sort_by(f64::total_cmp);
        t.dedup_by(|a, b| (*a - *b).abs() < 1.0e-9);
        t.into_iter().map(|t| [t, factor * self.at(t)]).collect()
    }
}

/// Structural system and what its reduction demands.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicSystem {
    pub name: String,
    pub response_modification: Coefficient,
    pub overstrength: Coefficient,
    pub displacement_amplification: Coefficient,
    /// Conception and detailing requirements that make the reduction valid.
    pub ductility_requirements: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicCategory {
    pub name: String,
    /// The category holds up to this ground acceleration, inclusive (m/s²).
    pub up_to: Coefficient,
    /// Empty: no seismic analysis is required.
    pub methods: Vec<MethodLimit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MethodLimit {
    pub method: SeismicMethod,
    /// Only for structures without any irregularity.
    pub regular_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum_period_s: Option<Coefficient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum_height_m: Option<Coefficient>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicStorey {
    pub name: String,
    /// Node that receives the storey force (diaphragm master).
    pub node_id: String,
    /// Above the base (m).
    pub height_m: f64,
    pub mass_kg: f64,
    /// Plan size of the storey along X and Y (m), for the accidental torsion.
    pub plan_m: [f64; 2],
}

/// Limits that classify the structure as irregular.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RegularityLimits {
    /// Smallest ratio of the stiffness of a storey to the one above.
    pub soft_storey_ratio: Coefficient,
    /// Largest ratio of masses of adjacent storeys.
    pub mass_ratio: Coefficient,
    /// Largest ratio of the maximum to the average drift of a storey.
    pub torsion_ratio: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquivalentStatic {
    /// Approximate period Ct·h^x.
    pub period_coefficient: Coefficient,
    pub period_exponent: Coefficient,
    /// Largest ratio of the period used to the approximate one.
    pub period_limit: Coefficient,
    /// Smallest seismic coefficient V/W.
    pub minimum_coefficient: Coefficient,
    /// `[period (s), k]` of the vertical distribution m·h^k, linear between
    /// points and constant outside.
    pub distribution_exponent: Vec<[Coefficient; 2]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicDefinition {
    pub name: String,
    /// Characteristic horizontal ground acceleration of the site (m/s²).
    pub site_acceleration: Coefficient,
    pub site_class: String,
    pub site_class_origin: ValueOrigin,
    pub spectrum: DesignSpectrum,
    pub importance: Coefficient,
    pub system: SeismicSystem,
    /// In increasing order of acceleration.
    pub categories: Vec<SeismicCategory>,
    pub storeys: Vec<SeismicStorey>,
    pub mass_origin: ValueOrigin,
    pub static_method: EquivalentStatic,
    /// Accidental eccentricity as a fraction of the plan size.
    pub accidental_eccentricity: Coefficient,
    /// Smallest ratio of the spectral base shear to the static one.
    pub minimum_spectral_ratio: Coefficient,
    /// Largest storey drift over the storey height.
    pub drift_limit: Coefficient,
    pub regularity: RegularityLimits,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyForce {
    pub storey: String,
    pub node_id: String,
    pub force_n: f64,
    /// Accidental torsion for a force along X and along Y (N·m, absolute).
    pub torsion_nm: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquivalentStaticResult {
    pub approximate_period_s: f64,
    pub period_used_s: f64,
    pub spectral_acceleration_m_per_s2: f64,
    pub seismic_coefficient: f64,
    pub minimum_governs: bool,
    pub weight_n: f64,
    pub base_shear_n: f64,
    pub distribution_exponent: f64,
    pub storeys: Vec<StoreyForce>,
}

/// Displacements of one storey under the static forces in one direction.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyDisplacement {
    /// At the mass centre (m).
    pub centre_m: f64,
    /// Largest and smallest displacement along the force at the edges (m).
    pub edges_m: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyCheck {
    pub storey: String,
    /// Shear over elastic drift (N/m).
    pub stiffness_n_per_m: f64,
    /// Cd·δ/I between floors (m).
    pub design_drift_m: f64,
    pub drift_ratio: f64,
    pub drift_within_limit: bool,
    pub torsion_ratio: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IrregularityKind {
    SoftStorey,
    Mass,
    Torsion,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Irregularity {
    pub kind: IrregularityKind,
    pub storey: String,
    pub value: f64,
    pub limit: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MethodCheck {
    pub category: String,
    pub method: SeismicMethod,
    pub allowed: bool,
    pub reason: String,
    pub allowed_methods: Vec<SeismicMethod>,
}

fn ascending<'a>(values: impl Iterator<Item = &'a Coefficient>) -> bool {
    let v: Vec<f64> = values.map(|c| c.value).collect();
    v.windows(2).all(|w| w[1] > w[0])
}

impl SeismicDefinition {
    pub fn error(&self) -> Option<Refusal> {
        let bad = |m: String| {
            Some(refusal(
                "seismic_definition_invalid",
                format!("Sismo '{}': {m}.", self.name),
            ))
        };
        if !text(&self.name, 200) || !text(&self.site_class, 200) || !text(&self.system.name, 200) {
            return bad("informe nome, classe do terreno e sistema estrutural".into());
        }
        if !self.site_class_origin.stated() || !self.mass_origin.stated() {
            return bad("informe fonte e justificativa da classe do terreno e das massas".into());
        }
        let s = &self.spectrum;
        let e = &self.static_method;
        let r = &self.regularity;
        let small = 1.0e-9;
        let checks = [
            self.site_acceleration
                .error("aceleração do local (m/s²)", 0.0, 20.0),
            s.ground.error("aceleração espectral em T = 0", small, 50.0),
            s.plateau.error("patamar do espectro", small, 100.0),
            s.plateau_start_s.error("início do patamar", small, 10.0),
            s.plateau_end_s.error("fim do patamar", small, 20.0),
            s.displacement_start_s
                .as_ref()
                .and_then(|c| c.error("início do ramo de deslocamento", small, 100.0)),
            self.importance.error("fator de importância", 0.1, 5.0),
            self.system.response_modification.error(
                "coeficiente de modificação da resposta",
                1.0,
                20.0,
            ),
            self.system
                .overstrength
                .error("sobre-resistência", 1.0, 20.0),
            self.system.displacement_amplification.error(
                "amplificação de deslocamentos",
                1.0,
                20.0,
            ),
            e.period_coefficient
                .error("coeficiente do período aproximado", small, 1.0),
            e.period_exponent
                .error("expoente do período aproximado", small, 2.0),
            e.period_limit.error("limite do período", 1.0, 10.0),
            e.minimum_coefficient
                .error("coeficiente sísmico mínimo", 0.0, 1.0),
            self.accidental_eccentricity
                .error("excentricidade acidental", 0.0, 0.5),
            self.minimum_spectral_ratio
                .error("razão mínima da força espectral", 0.0, 1.0),
            self.drift_limit
                .error("limite de deslocamento relativo", small, 0.1),
            r.soft_storey_ratio.error("pavimento flexível", 0.0, 1.0),
            r.mass_ratio.error("razão de massas", 1.0, 100.0),
            r.torsion_ratio.error("irregularidade torcional", 1.0, 2.0),
        ];
        if let Some(e) = checks.into_iter().flatten().next() {
            return bad(e);
        }
        if s.plateau.value < s.ground.value
            || !ascending(
                [&s.plateau_start_s, &s.plateau_end_s]
                    .into_iter()
                    .chain(&s.displacement_start_s),
            )
        {
            return bad("espectro com patamar acima de T = 0 e períodos crescentes".into());
        }
        if self.system.response_modification.value > 1.0
            && self.system.ductility_requirements.is_empty()
        {
            return bad("coeficiente de modificação maior que 1 exige as exigências de ductilidade e detalhamento do sistema".into());
        }
        if self
            .system
            .ductility_requirements
            .iter()
            .any(|t| !text(t, 2_000))
        {
            return bad("exigência de ductilidade vazia".into());
        }
        let k = &e.distribution_exponent;
        if k.is_empty() || k.len() > 20 || !ascending(k.iter().map(|p| &p[0])) {
            return bad("expoente da distribuição vertical com períodos crescentes".into());
        }
        if let Some(e) = k.iter().find_map(|[t, k]| {
            t.error("período do expoente", 0.0, 100.0).or(k.error(
                "expoente da distribuição",
                0.0,
                5.0,
            ))
        }) {
            return bad(e);
        }
        if self.categories.is_empty()
            || self.categories.len() > 20
            || !ascending(self.categories.iter().map(|c| &c.up_to))
        {
            return bad("categorias em ordem crescente de aceleração".into());
        }
        for c in &self.categories {
            let error = c.up_to.error("limite da categoria", 0.0, 50.0).or_else(|| {
                c.methods.iter().find_map(|m| {
                    m.maximum_period_s
                        .as_ref()
                        .and_then(|c| c.error("período máximo do método", small, 100.0))
                        .or_else(|| {
                            m.maximum_height_m
                                .as_ref()
                                .and_then(|c| c.error("altura máxima do método", small, 2_000.0))
                        })
                })
            });
            if let Some(e) = error {
                return bad(e);
            }
            if !text(&c.name, 200) {
                return bad("categoria sem nome".into());
            }
        }
        let p = |v: f64| v.is_finite() && v > 0.0;
        if self.storeys.is_empty()
            || self.storeys.len() > MAX_STOREYS
            || self.storeys.iter().any(|s| {
                !text(&s.name, 200)
                    || !text(&s.node_id, 128)
                    || !p(s.height_m)
                    || !p(s.mass_kg)
                    || !p(s.plan_m[0])
                    || !p(s.plan_m[1])
            })
            || self
                .storeys
                .windows(2)
                .any(|w| w[1].height_m <= w[0].height_m)
        {
            return bad(
                "pavimentos da base ao topo, com nome, nó, altura, massa e dimensões positivas"
                    .into(),
            );
        }
        let nodes: BTreeSet<_> = self.storeys.iter().map(|s| &s.node_id).collect();
        if nodes.len() != self.storeys.len() {
            return bad("cada pavimento tem o seu nó".into());
        }
        None
    }

    pub fn category(&self) -> Result<&SeismicCategory, Refusal> {
        let a = self.site_acceleration.value;
        self.categories
            .iter()
            .find(|c| a <= c.up_to.value)
            .ok_or_else(|| {
                refusal(
                    "seismic_category_out_of_range",
                    format!(
                        "Sismo '{}': aceleração {a} m/s² acima da última categoria declarada.",
                        self.name
                    ),
                )
            })
    }

    /// Applies the declared limits. `irregular` is `None` while the structure
    /// has not been checked, and then counts as irregular.
    pub fn method_check(
        &self,
        method: SeismicMethod,
        period: f64,
        irregular: Option<bool>,
    ) -> Result<MethodCheck, Refusal> {
        let c = self.category()?;
        let height = self.storeys.last().map_or(0.0, |s| s.height_m);
        let verdict = |m: &MethodLimit| -> Result<(), String> {
            if m.regular_only && irregular != Some(false) {
                return Err(if irregular.is_none() {
                    "a regularidade ainda não foi verificada".into()
                } else {
                    "a estrutura é irregular".into()
                });
            }
            if let Some(t) = &m.maximum_period_s
                && period > t.value
            {
                return Err(format!(
                    "período {period:.3} s acima do limite {:.3} s",
                    t.value
                ));
            }
            if let Some(h) = &m.maximum_height_m
                && height > h.value
            {
                return Err(format!(
                    "altura {height:.2} m acima do limite {:.2} m",
                    h.value
                ));
            }
            Ok(())
        };
        let allowed: Vec<SeismicMethod> = c
            .methods
            .iter()
            .filter(|m| verdict(m).is_ok())
            .map(|m| m.method)
            .collect();
        let reason = if c.methods.is_empty() {
            "a categoria não exige análise sísmica".to_owned()
        } else {
            match c.methods.iter().find(|m| m.method == method) {
                None => "o método não consta da categoria".into(),
                Some(m) => verdict(m)
                    .err()
                    .unwrap_or_else(|| "dentro dos limites declarados".into()),
            }
        };
        Ok(MethodCheck {
            category: c.name.clone(),
            method,
            allowed: c.methods.is_empty() || allowed.contains(&method),
            reason,
            allowed_methods: allowed,
        })
    }

    /// Reduction of the elastic spectrum: I/R.
    pub fn reduction(&self) -> f64 {
        self.importance.value / self.system.response_modification.value
    }

    /// Static forces for a fundamental period computed on the model.
    pub fn equivalent_static(&self, period: f64) -> Result<EquivalentStaticResult, Refusal> {
        if let Some(e) = self.error() {
            return Err(e);
        }
        if !period.is_finite() || period <= 0.0 {
            return Err(refusal(
                "seismic_period_missing",
                "Informe o período fundamental na direção da ação (análise modal).",
            ));
        }
        const G: f64 = 9.806_65;
        let e = &self.static_method;
        let height = self.storeys.last().map_or(0.0, |s| s.height_m);
        let approximate = e.period_coefficient.value * height.powf(e.period_exponent.value);
        let used = period.min(e.period_limit.value * approximate);
        let sa = self.spectrum.at(used);
        // The static method keeps the plateau for short periods.
        let sa = if used < self.spectrum.plateau_start_s.value {
            self.spectrum.plateau.value
        } else {
            sa
        };
        let computed = sa * self.reduction() / G;
        let minimum = e.minimum_coefficient.value;
        let cs = computed.max(minimum);
        let weight = G * self.storeys.iter().map(|s| s.mass_kg).sum::<f64>();
        let table: Vec<[f64; 2]> = e
            .distribution_exponent
            .iter()
            .map(|[t, k]| [t.value, k.value])
            .collect();
        let k = interpolate(&table, used);
        let shape: Vec<f64> = self
            .storeys
            .iter()
            .map(|s| s.mass_kg * s.height_m.powf(k))
            .collect();
        let total: f64 = shape.iter().sum();
        let shear = cs * weight;
        let ecc = self.accidental_eccentricity.value;
        Ok(EquivalentStaticResult {
            approximate_period_s: approximate,
            period_used_s: used,
            spectral_acceleration_m_per_s2: sa,
            seismic_coefficient: cs,
            minimum_governs: minimum > computed,
            weight_n: weight,
            base_shear_n: shear,
            distribution_exponent: k,
            storeys: self
                .storeys
                .iter()
                .zip(&shape)
                .map(|(s, w)| {
                    let f = shear * w / total;
                    StoreyForce {
                        storey: s.name.clone(),
                        node_id: s.node_id.clone(),
                        force_n: f,
                        // A force along X is eccentric along Y, and vice versa.
                        torsion_nm: [f * ecc * s.plan_m[1], f * ecc * s.plan_m[0]],
                    }
                })
                .collect(),
        })
    }

    /// Drifts and irregularities from the displacements of the static forces.
    pub fn storey_checks(
        &self,
        forces: &EquivalentStaticResult,
        displacements: &[StoreyDisplacement],
    ) -> Result<(Vec<StoreyCheck>, Vec<Irregularity>), Refusal> {
        if displacements.len() != self.storeys.len() || forces.storeys.len() != self.storeys.len() {
            return Err(refusal(
                "seismic_storey_mismatch",
                "Deslocamentos e pavimentos em número diferente.",
            ));
        }
        let mut checks: Vec<StoreyCheck> = Vec::new();
        let mut below = StoreyDisplacement {
            centre_m: 0.0,
            edges_m: [0.0; 2],
        };
        let mut z = 0.0;
        for (i, (s, d)) in self.storeys.iter().zip(displacements).enumerate() {
            let shear: f64 = forces.storeys[i..].iter().map(|f| f.force_n).sum();
            let drift = d.centre_m - below.centre_m;
            let edges = [0, 1].map(|k| d.edges_m[k] - below.edges_m[k]);
            let average = (edges[0] + edges[1]) / 2.0;
            let largest = edges[0].abs().max(edges[1].abs());
            let design = self.system.displacement_amplification.value * largest.max(drift.abs())
                / self.importance.value;
            let ratio = design / (s.height_m - z);
            if !drift.is_finite() || drift.abs() < f64::MIN_POSITIVE {
                return Err(refusal(
                    "seismic_storey_drift",
                    format!(
                        "Pavimento '{}' sem deslocamento relativo; confira os nós dos pavimentos.",
                        s.name
                    ),
                ));
            }
            checks.push(StoreyCheck {
                storey: s.name.clone(),
                stiffness_n_per_m: shear / drift.abs(),
                design_drift_m: design,
                drift_ratio: ratio,
                drift_within_limit: ratio <= self.drift_limit.value,
                torsion_ratio: if average == 0.0 {
                    f64::MAX
                } else {
                    largest / average.abs()
                },
            });
            below = *d;
            z = s.height_m;
        }
        let mut irregular = Vec::new();
        let r = &self.regularity;
        for (i, c) in checks.iter().enumerate() {
            let mut add = |kind, value: f64, limit: &Coefficient, fails: bool| {
                if fails {
                    irregular.push(Irregularity {
                        kind,
                        storey: c.storey.clone(),
                        value,
                        limit: limit.value,
                    });
                }
            };
            if let Some(above) = checks.get(i + 1) {
                let v = c.stiffness_n_per_m / above.stiffness_n_per_m;
                add(
                    IrregularityKind::SoftStorey,
                    v,
                    &r.soft_storey_ratio,
                    v < r.soft_storey_ratio.value,
                );
                let (a, b) = (self.storeys[i].mass_kg, self.storeys[i + 1].mass_kg);
                let v = a.max(b) / a.min(b);
                add(
                    IrregularityKind::Mass,
                    v,
                    &r.mass_ratio,
                    v > r.mass_ratio.value,
                );
            }
            add(
                IrregularityKind::Torsion,
                c.torsion_ratio,
                &r.torsion_ratio,
                c.torsion_ratio > r.torsion_ratio.value,
            );
        }
        Ok((checks, irregular))
    }

    /// Requirements that no calculation here satisfies.
    pub fn pending_requirements(&self) -> Vec<String> {
        self.system
            .ductility_requirements
            .iter()
            .cloned()
            .chain(std::iter::once(
                "Dimensionamento e detalhamento sismorresistente ainda não verificados pelo Prumo."
                    .into(),
            ))
            .collect()
    }
}

fn interpolate(points: &[[f64; 2]], x: f64) -> f64 {
    let k = points.partition_point(|p| p[0] <= x);
    if k == 0 {
        return points[0][1];
    }
    if k == points.len() {
        return points[k - 1][1];
    }
    let (a, b) = (points[k - 1], points[k]);
    a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declared::NormReference;

    fn c(value: f64) -> Coefficient {
        Coefficient {
            value,
            reference: NormReference {
                norm: "Norma do ensaio".into(),
                edition: "2026".into(),
                item: "valor fictício".into(),
                condition: "ensaio do Prumo".into(),
                informed_by: "teste".into(),
            },
        }
    }
    fn origin() -> ValueOrigin {
        ValueOrigin {
            source: "ensaio".into(),
            justification: "valor do teste".into(),
        }
    }
    fn building(masses: &[f64]) -> SeismicDefinition {
        SeismicDefinition {
            name: "ensaio".into(),
            site_acceleration: c(1.0),
            site_class: "terreno do ensaio".into(),
            site_class_origin: origin(),
            spectrum: DesignSpectrum {
                ground: c(1.0),
                plateau: c(2.5),
                plateau_start_s: c(0.1),
                plateau_end_s: c(0.5),
                displacement_start_s: Some(c(4.0)),
            },
            importance: c(1.25),
            system: SeismicSystem {
                name: "pórtico".into(),
                response_modification: c(5.0),
                overstrength: c(3.0),
                displacement_amplification: c(4.0),
                ductility_requirements: vec!["exigência fictícia".into()],
            },
            categories: vec![
                SeismicCategory {
                    name: "nula".into(),
                    up_to: c(0.5),
                    methods: vec![],
                },
                SeismicCategory {
                    name: "média".into(),
                    up_to: c(1.0),
                    methods: vec![
                        MethodLimit {
                            method: SeismicMethod::EquivalentStatic,
                            regular_only: true,
                            maximum_period_s: Some(c(1.5)),
                            maximum_height_m: Some(c(50.0)),
                        },
                        MethodLimit {
                            method: SeismicMethod::ResponseSpectrum,
                            regular_only: false,
                            maximum_period_s: None,
                            maximum_height_m: None,
                        },
                    ],
                },
                SeismicCategory {
                    name: "alta".into(),
                    up_to: c(1.5),
                    methods: vec![MethodLimit {
                        method: SeismicMethod::ResponseSpectrum,
                        regular_only: false,
                        maximum_period_s: None,
                        maximum_height_m: None,
                    }],
                },
            ],
            storeys: masses
                .iter()
                .enumerate()
                .map(|(i, m)| SeismicStorey {
                    name: format!("P{}", i + 1),
                    node_id: format!("n{i}"),
                    height_m: 3.0 * (i as f64 + 1.0),
                    mass_kg: *m,
                    plan_m: [20.0, 10.0],
                })
                .collect(),
            mass_origin: origin(),
            static_method: EquivalentStatic {
                period_coefficient: c(0.05),
                period_exponent: c(0.9),
                period_limit: c(1.6),
                minimum_coefficient: c(0.01),
                distribution_exponent: vec![[c(0.5), c(1.0)], [c(2.5), c(2.0)]],
            },
            accidental_eccentricity: c(0.05),
            minimum_spectral_ratio: c(0.85),
            drift_limit: c(0.02),
            regularity: RegularityLimits {
                soft_storey_ratio: c(0.7),
                mass_ratio: c(1.5),
                torsion_ratio: c(1.2),
            },
        }
    }

    /// Espectro contínuo e contas à mão de força na base e distribuição.
    #[test]
    fn base_shear_and_distribution_match_the_hand_calculation() {
        let d = building(&[1.0e5, 1.0e5, 1.0e5]);
        for t in [0.1, 0.5, 4.0] {
            assert!((d.spectrum.at(t - 1e-9) - d.spectrum.at(t + 1e-9)).abs() < 1e-6);
        }
        assert_eq!(d.spectrum.at(0.0), 1.0);
        assert!((d.spectrum.at(8.0) - 2.5 * 0.5 * 4.0 / 64.0).abs() < 1e-12);
        // T curto: patamar. V = m·Sa·I/R = 3e5·2,5·0,25.
        let r = d.equivalent_static(0.3).unwrap();
        assert!((r.base_shear_n - 187_500.0).abs() < 1e-6 && !r.minimum_governs);
        // k = 1: 1/6, 2/6, 3/6.
        for (s, k) in r.storeys.iter().zip([1.0, 2.0, 3.0]) {
            assert!((s.force_n - 187_500.0 * k / 6.0).abs() < 1e-6);
            assert!(
                (s.torsion_nm[0] - s.force_n * 0.5).abs() < 1e-9
                    && (s.torsion_nm[1] - s.force_n).abs() < 1e-9
            );
        }
        // Período calculado muito longo fica limitado a 1,6·Ta.
        let long = d.equivalent_static(9.0).unwrap();
        assert!((long.period_used_s - 1.6 * 0.05 * 9.0_f64.powf(0.9)).abs() < 1e-12);
        let mut d = d;
        d.static_method.minimum_coefficient = c(0.2);
        let r = d.equivalent_static(0.3).unwrap();
        assert!(r.minimum_governs && (r.base_shear_n - 0.2 * 3.0e5 * 9.80665).abs() < 1e-6);
    }

    /// Fronteiras de categoria (inclusivas) e limites de cada método.
    #[test]
    fn category_boundaries_and_method_limits() {
        use SeismicMethod::*;
        let mut d = building(&[1.0e5; 3]);
        let check = |d: &SeismicDefinition, m, t, i| d.method_check(m, t, i).unwrap();
        assert!(check(&d, EquivalentStatic, 1.5, Some(false)).allowed);
        assert!(!check(&d, EquivalentStatic, 1.5 + 1e-9, Some(false)).allowed);
        assert!(!check(&d, EquivalentStatic, 1.0, Some(true)).allowed);
        assert!(!check(&d, EquivalentStatic, 1.0, None).allowed);
        assert!(check(&d, ResponseSpectrum, 3.0, Some(true)).allowed);
        d.site_acceleration = c(1.0 + 1e-9);
        assert_eq!(
            check(&d, EquivalentStatic, 1.0, Some(false)).category,
            "alta"
        );
        assert!(!check(&d, EquivalentStatic, 1.0, Some(false)).allowed);
        d.site_acceleration = c(0.5);
        assert_eq!(check(&d, EquivalentStatic, 1.0, None).category, "nula");
        d.site_acceleration = c(1.6);
        assert_eq!(
            d.category().unwrap_err().code,
            "seismic_category_out_of_range"
        );
    }

    #[test]
    fn irregularities_and_drifts_are_found() {
        let d = building(&[1.0e5, 1.0e5, 1.6e5]);
        let f = d.equivalent_static(0.3).unwrap();
        let even = |v: f64| StoreyDisplacement {
            centre_m: v,
            edges_m: [v, v],
        };
        // Rigidez dos pavimentos na proporção dos cortantes: K iguais.
        let v: Vec<f64> = (0..3)
            .map(|i| f.storeys[i..].iter().map(|s| s.force_n).sum())
            .collect();
        let k = 1.0e8;
        let u = [v[0] / k, (v[0] + v[1]) / k, (v[0] + v[1] + v[2]) / k];
        let (checks, irregular) = d.storey_checks(&f, &u.map(even)).unwrap();
        assert!(
            checks
                .iter()
                .all(|c| (c.stiffness_n_per_m / k - 1.0).abs() < 1e-9 && c.drift_within_limit)
        );
        assert!((checks[0].design_drift_m - 4.0 * u[0] / 1.25).abs() < 1e-15);
        assert_eq!(
            irregular.iter().map(|i| i.kind).collect::<Vec<_>>(),
            [IrregularityKind::Mass]
        );
        // Térreo com metade da rigidez e topo torcido.
        let mut soft = [
            2.0 * v[0] / k,
            2.0 * v[0] / k + v[1] / k,
            2.0 * v[0] / k + (v[1] + v[2]) / k,
        ]
        .map(even);
        soft[2].edges_m[0] += 0.5 * v[2] / k;
        soft[2].edges_m[1] -= 0.5 * v[2] / k;
        let kinds: Vec<_> = d
            .storey_checks(&f, &soft)
            .unwrap()
            .1
            .iter()
            .map(|i| (i.kind, i.storey.clone()))
            .collect();
        assert_eq!(
            kinds,
            [
                (IrregularityKind::SoftStorey, "P1".into()),
                (IrregularityKind::Mass, "P2".into()),
                (IrregularityKind::Torsion, "P3".into())
            ]
        );
    }

    #[test]
    fn reduction_without_ductility_requirements_is_refused() {
        let mut d = building(&[1.0e5]);
        assert_eq!(d.pending_requirements().len(), 2);
        d.system.ductility_requirements.clear();
        assert_eq!(d.error().unwrap().code, "seismic_definition_invalid");
        d.system.response_modification = c(1.0);
        assert!(d.error().is_none() && d.pending_requirements().len() == 1);
        d.importance.reference.norm.clear();
        assert!(d.error().is_some());
    }
}
