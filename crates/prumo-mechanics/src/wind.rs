//! Static wind (PRU-033): pressures and forces from declared speeds, factors
//! and coefficients. No map, table or coefficient of a standard is bundled.
//!
//! V(z) = V0·Πfactors·direction·profile(z); q = ½·ρ·V²; the net pressure of a
//! zone is q·(Cpe − Cpi) and pushes against its outward normal when positive.
use crate::declared::{Coefficient, Refusal, ValueOrigin, refusal, text};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_ZONES: usize = 500;
pub const MAX_DIRECTIONS: usize = 72;
pub const MAX_PATCHES: usize = 50_000;
/// Largest distance of a vertex to the plane of its zone (m).
pub const PLANE_TOLERANCE_M: f64 = 1.0e-3;

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, k: f64) -> V3 {
    a.map(|v| v * k)
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileInterpolation {
    /// Each value applies up to its height.
    Stepped,
    /// Linear between heights, constant below the first one.
    Linear,
}

/// Dimensionless variation of the speed with the height above the ground.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SpeedProfile {
    /// `[height (m), factor]` with increasing heights; no extrapolation above
    /// the last one.
    Table {
        points: Vec<[f64; 2]>,
        interpolation: ProfileInterpolation,
    },
    /// coefficient·(z/reference)^exponent, constant below `minimum_height_m`.
    Power {
        coefficient: f64,
        exponent: f64,
        reference_height_m: f64,
        minimum_height_m: f64,
        maximum_height_m: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedCoefficient {
    pub name: String,
    pub coefficient: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindDirection {
    pub id: String,
    /// Where the wind blows to, counter-clockwise from +X in plan (degrees).
    pub azimuth_deg: f64,
    /// Factor of the speed in this direction; absent means 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_factor: Option<Coefficient>,
}

impl WindDirection {
    pub fn vector(&self) -> V3 {
        let a = self.azimuth_deg.to_radians();
        [a.cos(), a.sin(), 0.0]
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureUnit {
    Pa,
    KPa,
    /// kgf/m², 9.80665 Pa.
    KgfPerM2,
}

impl PressureUnit {
    pub fn si(self) -> f64 {
        match self {
            Self::Pa => 1.0,
            Self::KPa => 1.0e3,
            Self::KgfPerM2 => 9.806_65,
        }
    }
}

/// Pressure of a zone for one wind direction.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalPressure {
    /// Cpe, positive pushing against the face.
    Coefficient { value: Coefficient },
    /// Net pressure measured in a specific test, with nothing else added.
    Measured {
        value: f64,
        unit: PressureUnit,
        origin: ValueOrigin,
    },
}

/// Pressure of a zone for one direction id.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionPressure {
    pub direction: String,
    pub pressure: ExternalPressure,
}

/// Coefficient for one direction id.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionCoefficient {
    pub direction: String,
    pub coefficient: Coefficient,
}

/// The entries name every direction exactly once.
fn covers<'a>(entries: impl Iterator<Item = &'a String>, directions: &BTreeSet<&str>) -> bool {
    let names: Vec<&str> = entries.map(String::as_str).collect();
    let unique: BTreeSet<&str> = names.iter().copied().collect();
    unique.len() == names.len() && unique == *directions
}

/// Where the force of a zone goes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WindTarget {
    /// Analytical surface in the plane of the zone.
    Surface { surface_id: String },
    /// Analytical member that receives the cladding: each strip becomes a line
    /// load over its own height, with the real eccentricity.
    Member { member_id: String },
    /// Storeys: `[node, bottom, top]`. Each strip goes to the node whose range
    /// holds its centre, as a force and the couple that keeps the resultant.
    Levels { levels: Vec<WindLevel> },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindLevel {
    pub node_id: String,
    pub bottom_m: f64,
    pub top_m: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HeightRule {
    /// The zone is cut in horizontal strips no taller than this, each with the
    /// speed at its middle.
    Strips { height_m: f64 },
    /// One speed for the whole zone, taken at this height above the ground.
    Reference { height_m: f64 },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindZone {
    pub id: String,
    /// Planar convex polygon, counter-clockwise seen from outside.
    pub polygon_m: Vec<V3>,
    pub height_rule: HeightRule,
    /// One entry per direction.
    pub external: Vec<DirectionPressure>,
    /// Whether the inner face is exposed to the internal pressure.
    pub internal_applies: bool,
    pub target: WindTarget,
}

/// Internal pressure hypothesis, always visible with the result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InternalCase {
    pub id: String,
    /// Permeability of the faces, in words.
    pub permeability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_opening: Option<DominantOpening>,
    /// Cpi of each direction, positive pushing outwards.
    pub coefficients: Vec<DirectionCoefficient>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DominantOpening {
    pub zone: String,
    pub area_m2: f64,
    pub description: String,
}

/// Limit of the static method (PRU-034).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StaticDomain {
    /// Lowest natural frequency (Hz) for which the static method applies.
    pub minimum_frequency_hz: Coefficient,
    /// Lowest natural frequency of the structure and where it comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub natural_frequency: Option<DeclaredFrequency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technical_review: Option<TechnicalReview>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredFrequency {
    pub value_hz: f64,
    pub origin: ValueOrigin,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TechnicalReview {
    pub responsible: String,
    pub justification: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindDefinition {
    pub name: String,
    /// V0 (m/s).
    pub basic_speed: Coefficient,
    pub air_density_kg_per_m3: Coefficient,
    /// Topography, statistical factor and others, multiplied.
    pub factors: Vec<NamedCoefficient>,
    pub profile: SpeedProfile,
    pub profile_origin: ValueOrigin,
    /// Height of the ground in the model (m).
    pub ground_z_m: f64,
    pub directions: Vec<WindDirection>,
    pub zones: Vec<WindZone>,
    pub internal: Vec<InternalCase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub static_domain: Option<StaticDomain>,
}

/// Part of a zone with uniform pressure.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindPatch {
    pub zone: String,
    pub polygon_m: Vec<V3>,
    pub centroid_m: V3,
    pub area_m2: f64,
    pub outward_normal: V3,
    pub speed_m_per_s: f64,
    pub dynamic_pressure_pa: f64,
    pub external_coefficient: Option<f64>,
    pub internal_coefficient: Option<f64>,
    /// Positive against the outer face.
    pub net_pressure_pa: f64,
    pub force_n: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindResultant {
    pub force_n: V3,
    /// About the origin of the model.
    pub moment_nm: V3,
}

pub fn resultant(patches: &[WindPatch]) -> WindResultant {
    patches.iter().fold(
        WindResultant {
            force_n: [0.0; 3],
            moment_nm: [0.0; 3],
        },
        |r, p| WindResultant {
            force_n: add(r.force_n, p.force_n),
            moment_nm: add(r.moment_nm, cross(p.centroid_m, p.force_n)),
        },
    )
}

/// Area, centroid and unit normal of a planar polygon.
pub fn polygon_properties(p: &[V3]) -> Option<(f64, V3, V3)> {
    let mut total = [0.0; 3];
    for k in 1..p.len().checked_sub(1)? {
        total = add(total, cross(sub(p[k], p[0]), sub(p[k + 1], p[0])));
    }
    let twice = norm(total);
    if !twice.is_finite() || twice <= 1.0e-9 {
        return None;
    }
    let n = scale(total, 1.0 / twice);
    let mut centroid = [0.0; 3];
    for k in 1..p.len() - 1 {
        let a = dot(cross(sub(p[k], p[0]), sub(p[k + 1], p[0])), n);
        centroid = add(centroid, scale(add(add(p[0], p[k]), p[k + 1]), a / 3.0));
    }
    Some((twice / 2.0, scale(centroid, 1.0 / twice), n))
}

/// Part of a convex polygon with sign·z ≤ sign·limit.
fn clip(p: &[V3], limit: f64, below: bool) -> Vec<V3> {
    let inside = |v: V3| if below { limit - v[2] } else { v[2] - limit };
    let mut out = Vec::new();
    for k in 0..p.len() {
        let (a, b) = (p[k], p[(k + 1) % p.len()]);
        let (da, db) = (inside(a), inside(b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            out.push(add(a, scale(sub(b, a), da / (da - db))));
        }
    }
    out
}

impl SpeedProfile {
    fn error(&self) -> Option<&'static str> {
        let p = |v: f64| v.is_finite() && v > 0.0;
        match self {
            Self::Table { points, .. } => (points.is_empty()
                || points.len() > 1_000
                || points
                    .iter()
                    .any(|x| !p(x[1]) || !x[0].is_finite() || x[0] < 0.0)
                || points.windows(2).any(|w| w[1][0] <= w[0][0]))
            .then_some("tabela com alturas crescentes e fatores positivos"),
            Self::Power {
                coefficient,
                exponent,
                reference_height_m,
                minimum_height_m,
                maximum_height_m,
            } => (!p(*coefficient)
                || !exponent.is_finite()
                || !(0.0..=1.0).contains(exponent)
                || !p(*reference_height_m)
                || !p(*minimum_height_m)
                || !p(*maximum_height_m)
                || maximum_height_m < minimum_height_m)
                .then_some("lei de potência com parâmetros positivos e expoente entre 0 e 1"),
        }
    }
    pub fn at(&self, height: f64) -> Option<f64> {
        match self {
            Self::Table {
                points,
                interpolation,
            } => {
                let k = points.iter().position(|p| height <= p[0] + 1.0e-9)?;
                if k == 0 || *interpolation == ProfileInterpolation::Stepped {
                    return Some(points[k][1]);
                }
                let (a, b) = (points[k - 1], points[k]);
                Some(a[1] + (b[1] - a[1]) * (height - a[0]) / (b[0] - a[0]))
            }
            Self::Power {
                coefficient,
                exponent,
                reference_height_m,
                minimum_height_m,
                maximum_height_m,
            } => (height <= maximum_height_m + 1.0e-9).then(|| {
                coefficient * (height.max(*minimum_height_m) / reference_height_m).powf(*exponent)
            }),
        }
    }
}

impl WindDefinition {
    pub fn error(&self) -> Option<Refusal> {
        let bad = |m: String| {
            Some(refusal(
                "wind_definition_invalid",
                format!("Vento '{}': {m}.", self.name),
            ))
        };
        if !text(&self.name, 200) {
            return bad("informe o nome".into());
        }
        let error = self
            .basic_speed
            .error("velocidade básica (m/s)", 0.1, 150.0)
            .or_else(|| {
                self.air_density_kg_per_m3
                    .error("massa específica do ar (kg/m³)", 0.5, 2.0)
            })
            .or_else(|| {
                self.factors
                    .iter()
                    .find_map(|f| f.coefficient.error(&f.name, 0.01, 10.0))
            });
        if let Some(e) = error {
            return bad(e);
        }
        if self.factors.iter().any(|f| !text(&f.name, 200)) {
            return bad("fator sem nome".into());
        }
        if let Some(e) = self.profile.error() {
            return bad(format!("perfil de velocidade: {e}"));
        }
        if !self.profile_origin.stated() {
            return bad("informe a fonte e a justificativa do perfil de velocidade".into());
        }
        if !self.ground_z_m.is_finite() {
            return bad("cota do terreno inválida".into());
        }
        if self.directions.is_empty()
            || self.directions.len() > MAX_DIRECTIONS
            || self.zones.is_empty()
            || self.zones.len() > MAX_ZONES
            || self.internal.is_empty()
            || self.internal.len() > 20
        {
            return bad("informe direções, zonas e ao menos uma hipótese de pressão interna (pode ser nula)".into());
        }
        let mut ids = BTreeSet::new();
        for d in &self.directions {
            if !text(&d.id, 64) || !ids.insert(d.id.as_str()) || !d.azimuth_deg.is_finite() {
                return bad(format!("direção '{}' repetida ou inválida", d.id));
            }
            if let Some(e) = d
                .speed_factor
                .as_ref()
                .and_then(|c| c.error("fator da direção", 0.01, 10.0))
            {
                return bad(e);
            }
        }
        let mut zones = BTreeSet::new();
        for z in &self.zones {
            if !text(&z.id, 64) || !zones.insert(z.id.as_str()) {
                return bad(format!("zona '{}' repetida ou sem nome", z.id));
            }
            if let Some(e) = self.zone_error(z, &ids) {
                return bad(format!("zona '{}': {e}", z.id));
            }
        }
        let mut internal = BTreeSet::new();
        for i in &self.internal {
            if !text(&i.id, 64) || !internal.insert(i.id.as_str()) || !text(&i.permeability, 2_000)
            {
                return bad(format!(
                    "pressão interna '{}': identificador único e hipótese de permeabilidade são obrigatórios",
                    i.id
                ));
            }
            if let Some(o) = &i.dominant_opening
                && (!zones.contains(o.zone.as_str())
                    || !text(&o.description, 2_000)
                    || !o.area_m2.is_finite()
                    || o.area_m2 <= 0.0)
            {
                return bad(format!(
                    "pressão interna '{}': abertura dominante exige zona existente, área e descrição",
                    i.id
                ));
            }
            if !covers(i.coefficients.iter().map(|c| &c.direction), &ids) {
                return bad(format!(
                    "pressão interna '{}': informe um coeficiente para cada direção",
                    i.id
                ));
            }
            for c in &i.coefficients {
                if let Some(e) = c.coefficient.error("Cpi", -10.0, 10.0) {
                    return bad(e);
                }
            }
        }
        if let Some(d) = &self.static_domain {
            if let Some(e) = d.minimum_frequency_hz.error(
                "frequência mínima do método estático (Hz)",
                1.0e-6,
                1.0e3,
            ) {
                return bad(e);
            }
            if d.natural_frequency
                .as_ref()
                .is_some_and(|f| !f.origin.stated() || !f.value_hz.is_finite() || f.value_hz <= 0.0)
            {
                return bad("frequência natural com valor positivo, fonte e justificativa".into());
            }
            if d.technical_review
                .as_ref()
                .is_some_and(|r| !text(&r.responsible, 200) || !text(&r.justification, 2_000))
            {
                return bad("revisão técnica com responsável e justificativa".into());
            }
        }
        None
    }

    fn zone_error(&self, z: &WindZone, directions: &BTreeSet<&str>) -> Option<String> {
        if !(3..=100).contains(&z.polygon_m.len())
            || z.polygon_m
                .iter()
                .flatten()
                .any(|v| !v.is_finite() || v.abs() > 1.0e6)
        {
            return Some("polígono com 3 a 100 vértices finitos".into());
        }
        let Some((_, _, n)) = polygon_properties(&z.polygon_m) else {
            return Some("polígono sem área".into());
        };
        let count = z.polygon_m.len();
        for k in 0..count {
            let [a, b, c] = [0, 1, 2].map(|j| z.polygon_m[(k + j) % count]);
            if dot(sub(a, z.polygon_m[0]), n).abs() > PLANE_TOLERANCE_M {
                return Some("polígono não é plano".into());
            }
            if dot(cross(sub(b, a), sub(c, b)), n) < -1.0e-9 {
                return Some("polígono não convexo; divida a zona".into());
            }
        }
        if !covers(z.external.iter().map(|p| &p.direction), directions) {
            return Some("informe a pressão externa de cada direção, inclusive as nulas".into());
        }
        for p in &z.external {
            match &p.pressure {
                ExternalPressure::Coefficient { value } => {
                    if let Some(e) = value.error("Cpe", -10.0, 10.0) {
                        return Some(e);
                    }
                }
                ExternalPressure::Measured {
                    value,
                    unit,
                    origin,
                } => {
                    if !origin.stated() || !value.is_finite() || (value * unit.si()).abs() > 5.0e4 {
                        return Some(
                            "pressão de ensaio com fonte, justificativa e valor até 50 kPa".into(),
                        );
                    }
                }
            }
        }
        let h = match z.height_rule {
            HeightRule::Strips { height_m } | HeightRule::Reference { height_m } => height_m,
        };
        if !h.is_finite() || h <= 0.0 {
            return Some("altura da regra deve ser positiva".into());
        }
        if let WindTarget::Levels { levels } = &z.target
            && (levels.is_empty()
                || levels.iter().any(|l| {
                    !l.bottom_m.is_finite() || !l.top_m.is_finite() || l.top_m <= l.bottom_m
                })
                || levels
                    .windows(2)
                    .any(|w| w[1].bottom_m < w[0].top_m - 1.0e-9))
        {
            return Some("pavimentos em ordem crescente, sem sobreposição".into());
        }
        None
    }

    fn speed(&self, direction: &WindDirection, height: f64) -> Result<f64, Refusal> {
        let profile = self.profile.at(height).ok_or_else(|| {
            refusal(
                "wind_profile_out_of_range",
                format!("Vento '{}': altura {height:.2} m acima do limite do perfil de velocidade; o perfil não é extrapolado.", self.name),
            )
        })?;
        Ok(self.basic_speed.value
            * self
                .factors
                .iter()
                .map(|f| f.coefficient.value)
                .product::<f64>()
            * direction.speed_factor.as_ref().map_or(1.0, |c| c.value)
            * profile)
    }

    /// Pressures of every zone for a direction and an internal hypothesis.
    pub fn patches(&self, direction: &str, internal: &str) -> Result<Vec<WindPatch>, Refusal> {
        if let Some(e) = self.error() {
            return Err(e);
        }
        let unknown = |what: &str| {
            refusal(
                "wind_unknown_case",
                format!("Vento '{}': {what} inexistente.", self.name),
            )
        };
        let d = self
            .directions
            .iter()
            .find(|d| d.id == direction)
            .ok_or_else(|| unknown("direção"))?;
        let i = self
            .internal
            .iter()
            .find(|i| i.id == internal)
            .ok_or_else(|| unknown("pressão interna"))?;
        let cpi = i
            .coefficients
            .iter()
            .find(|c| c.direction == direction)
            .map_or(0.0, |c| c.coefficient.value);
        let mut out = Vec::new();
        for z in &self.zones {
            let Some(external) = z.external.iter().find(|p| p.direction == direction) else {
                return Err(unknown("direção"));
            };
            let (low, high) = z
                .polygon_m
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
                    (l.min(p[2]), h.max(p[2]))
                });
            if low < self.ground_z_m - 1.0e-6 {
                return Err(refusal(
                    "wind_zone_below_ground",
                    format!("Zona '{}' abaixo da cota do terreno.", z.id),
                ));
            }
            let cuts: Vec<f64> = match z.height_rule {
                HeightRule::Reference { .. } => vec![low, high],
                HeightRule::Strips { height_m } => {
                    // The steps of the profile are also cut, so that each strip
                    // has one speed.
                    let mut cuts = vec![low, high];
                    if let SpeedProfile::Table { points, .. } = &self.profile {
                        cuts.extend(
                            points
                                .iter()
                                .map(|p| p[0] + self.ground_z_m)
                                .filter(|h| *h > low + 1e-6 && *h < high - 1e-6),
                        );
                    }
                    if let WindTarget::Levels { levels } = &z.target {
                        cuts.extend(
                            levels
                                .iter()
                                .flat_map(|l| [l.bottom_m, l.top_m])
                                .filter(|h| *h > low + 1e-6 && *h < high - 1e-6),
                        );
                    }
                    cuts.sort_by(f64::total_cmp);
                    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
                    let mut fine = vec![cuts[0]];
                    for w in cuts.windows(2) {
                        let n = ((w[1] - w[0]) / height_m - 1e-9).ceil().max(1.0);
                        if n > MAX_PATCHES as f64 {
                            return Err(refusal(
                                "wind_patch_limit",
                                format!("Zona '{}': faixas demais.", z.id),
                            ));
                        }
                        for k in 1..=n as usize {
                            fine.push(if k as f64 >= n {
                                w[1]
                            } else {
                                w[0] + (w[1] - w[0]) * k as f64 / n
                            });
                        }
                    }
                    fine
                }
            };
            let pieces: Vec<(Vec<V3>, f64)> =
                if high - low < 1.0e-6 || matches!(z.height_rule, HeightRule::Reference { .. }) {
                    let height = match z.height_rule {
                        HeightRule::Reference { height_m } => height_m,
                        HeightRule::Strips { .. } => (low + high) / 2.0 - self.ground_z_m,
                    };
                    vec![(z.polygon_m.clone(), height)]
                } else {
                    cuts.windows(2)
                        .map(|w| {
                            (
                                clip(&clip(&z.polygon_m, w[0], false), w[1], true),
                                (w[0] + w[1]) / 2.0 - self.ground_z_m,
                            )
                        })
                        .collect()
                };
            for (polygon, height) in pieces {
                let Some((area, centroid, _)) = polygon_properties(&polygon) else {
                    continue;
                };
                // The normal of the whole zone: slivers would lose digits.
                let Some((_, _, n)) = polygon_properties(&z.polygon_m) else {
                    continue;
                };
                let speed = self.speed(d, height)?;
                let q = 0.5 * self.air_density_kg_per_m3.value * speed * speed;
                let (cpe, cpi, net) = match &external.pressure {
                    ExternalPressure::Coefficient { value } => {
                        let inner = z.internal_applies.then_some(cpi);
                        (
                            Some(value.value),
                            inner,
                            q * (value.value - inner.unwrap_or(0.0)),
                        )
                    }
                    ExternalPressure::Measured { value, unit, .. } => {
                        (None, None, value * unit.si())
                    }
                };
                out.push(WindPatch {
                    zone: z.id.clone(),
                    polygon_m: polygon,
                    centroid_m: centroid,
                    area_m2: area,
                    outward_normal: n,
                    speed_m_per_s: speed,
                    dynamic_pressure_pa: q,
                    external_coefficient: cpe,
                    internal_coefficient: cpi,
                    net_pressure_pa: net,
                    force_n: scale(n, -net * area),
                });
                if out.len() > MAX_PATCHES {
                    return Err(refusal(
                        "wind_patch_limit",
                        format!("Mais de {MAX_PATCHES} faixas; aumente a altura das faixas."),
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Whether the static method may be used: blocked outside its domain
    /// unless a named person reviewed it (PRU-034).
    pub fn static_method(&self) -> Result<StaticMethodCheck, Refusal> {
        let Some(d) = &self.static_domain else {
            return Err(refusal(
                "wind_static_domain_missing",
                format!(
                    "Vento '{}': declare o limite de aplicação do método estático e a frequência natural da estrutura.",
                    self.name
                ),
            ));
        };
        let limit = d.minimum_frequency_hz.value;
        let frequency = d.natural_frequency.as_ref().map(|f| f.value_hz);
        let inside = frequency.is_some_and(|f| f >= limit);
        if !inside && d.technical_review.is_none() {
            return Err(match frequency {
                None => refusal(
                    "wind_natural_frequency_missing",
                    format!(
                        "Vento '{}': informe a frequência natural (análise modal) para confirmar o método estático.",
                        self.name
                    ),
                ),
                Some(f) => refusal(
                    "wind_static_out_of_domain",
                    format!(
                        "Vento '{}': frequência natural {f:.3} Hz abaixo do limite {limit:.3} Hz do método estático. Use resposta dinâmica ou registre revisão técnica.",
                        self.name
                    ),
                ),
            });
        }
        Ok(StaticMethodCheck {
            minimum_frequency_hz: limit,
            natural_frequency_hz: frequency,
            inside_domain: inside,
            reviewed_by: if inside {
                None
            } else {
                d.technical_review.as_ref().map(|r| r.responsible.clone())
            },
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StaticMethodCheck {
    pub minimum_frequency_hz: f64,
    pub natural_frequency_hz: Option<f64>,
    pub inside_domain: bool,
    /// Who accepted the method outside its domain.
    pub reviewed_by: Option<String>,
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
                item: "tabela fictícia".into(),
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

    fn at_x(pressure: ExternalPressure) -> DirectionPressure {
        DirectionPressure {
            direction: "x".into(),
            pressure,
        }
    }

    /// Prédio de planta a × b e altura h girado de `turn` graus: quatro
    /// fachadas, vento local em +x (barlavento é a face x = 0).
    fn building(turn: f64, a: f64, b: f64, h: f64) -> WindDefinition {
        let (s, k) = turn.to_radians().sin_cos();
        let p = |x: f64, y: f64, z: f64| [k * x - s * y, s * x + k * y, z];
        let face = |id: &str, from: (f64, f64), to: (f64, f64), cpe: f64| WindZone {
            id: id.into(),
            polygon_m: vec![
                p(from.0, from.1, 0.0),
                p(to.0, to.1, 0.0),
                p(to.0, to.1, h),
                p(from.0, from.1, h),
            ],
            height_rule: HeightRule::Strips { height_m: 0.5 },
            external: vec![at_x(ExternalPressure::Coefficient { value: c(cpe) })],
            internal_applies: true,
            target: WindTarget::Levels {
                levels: vec![WindLevel {
                    node_id: "n".into(),
                    bottom_m: 0.0,
                    top_m: h,
                }],
            },
        };
        WindDefinition {
            name: "ensaio".into(),
            basic_speed: c(40.0),
            air_density_kg_per_m3: c(1.2),
            factors: vec![NamedCoefficient {
                name: "topografia".into(),
                coefficient: c(1.1),
            }],
            profile: SpeedProfile::Power {
                coefficient: 1.0,
                exponent: 0.15,
                reference_height_m: 10.0,
                minimum_height_m: 1.0e-6,
                maximum_height_m: 100.0,
            },
            profile_origin: origin(),
            ground_z_m: 0.0,
            directions: vec![WindDirection {
                id: "x".into(),
                azimuth_deg: turn,
                speed_factor: None,
            }],
            zones: vec![
                face("barlavento", (0.0, b), (0.0, 0.0), 0.8),
                face("sotavento", (a, 0.0), (a, b), -0.5),
                face("lateral-1", (0.0, 0.0), (a, 0.0), -0.9),
                face("lateral-2", (a, b), (0.0, b), -0.9),
            ],
            internal: vec![InternalCase {
                id: "vazio".into(),
                permeability: "quatro faces igualmente permeáveis".into(),
                dominant_opening: None,
                coefficients: vec![DirectionCoefficient {
                    direction: "x".into(),
                    coefficient: c(0.2),
                }],
            }],
            static_domain: None,
        }
    }

    /// Integral fechada do perfil: F = ½ρ(V0·S)²·b·(0,8+0,5)·∫(z/10)^0,3 dz.
    #[test]
    fn regular_building_matches_the_closed_integral_in_any_rotation() {
        let (a, b, h) = (12.0, 20.0, 30.0);
        let q0 = 0.5 * 1.2 * (40.0_f64 * 1.1).powi(2);
        let force = q0 * b * 1.3 * 10.0 * (h / 10.0_f64).powf(1.3) / 1.3;
        // Momento na base: ∫ z·(z/10)^0,3 dz = 100·(h/10)^2,3/2,3.
        let overturning = q0 * b * 1.3 * 100.0 * (h / 10.0_f64).powf(2.3) / 2.3;
        for turn in [0.0, 30.0, 90.0, 215.0] {
            let r = resultant(&building(turn, a, b, h).patches("x", "vazio").unwrap());
            let (s, k) = f64::to_radians(turn).sin_cos();
            let along = k * r.force_n[0] + s * r.force_n[1];
            let across = -s * r.force_n[0] + k * r.force_n[1];
            assert!((along / force - 1.0).abs() < 1e-3, "{along} {force}");
            assert!(across.abs() < 1e-9 * force && r.force_n[2] == 0.0);
            let m = -s * r.moment_nm[0] + k * r.moment_nm[1];
            assert!((m / overturning - 1.0).abs() < 1e-3, "{m} {overturning}");
        }
    }

    /// Galpão de duas águas com abertura dominante: resultante vertical das
    /// águas e horizontal da estrutura calculadas à mão, com q uniforme.
    #[test]
    fn shed_with_dominant_opening_matches_the_hand_sum() {
        let mut w = building(0.0, 10.0, 30.0, 5.0);
        let q = 0.5 * 1.2 * (40.0_f64 * 1.1 * 0.9).powi(2);
        w.profile = SpeedProfile::Table {
            points: vec![[20.0, 0.9]],
            interpolation: ProfileInterpolation::Stepped,
        };
        let roof = |id: &str, p: [V3; 4], cpe: f64| WindZone {
            id: id.into(),
            polygon_m: p.to_vec(),
            external: vec![at_x(ExternalPressure::Coefficient { value: c(cpe) })],
            ..w.zones[0].clone()
        };
        let slopes = [
            roof(
                "agua-1",
                [
                    [0.0, 0.0, 5.0],
                    [5.0, 0.0, 7.0],
                    [5.0, 30.0, 7.0],
                    [0.0, 30.0, 5.0],
                ],
                -1.0,
            ),
            roof(
                "agua-2",
                [
                    [5.0, 0.0, 7.0],
                    [10.0, 0.0, 5.0],
                    [10.0, 30.0, 5.0],
                    [5.0, 30.0, 7.0],
                ],
                -0.4,
            ),
        ];
        w.zones.extend(slopes);
        w.internal.push(InternalCase {
            id: "portão aberto".into(),
            permeability: "abertura dominante a barlavento".into(),
            dominant_opening: Some(DominantOpening {
                zone: "barlavento".into(),
                area_m2: 25.0,
                description: "portão 5 × 5 m".into(),
            }),
            coefficients: vec![DirectionCoefficient {
                direction: "x".into(),
                coefficient: c(0.7),
            }],
        });
        for (case, cpi) in [("vazio", 0.2), ("portão aberto", 0.7)] {
            let r = resultant(&w.patches("x", case).unwrap());
            // Projeção horizontal de cada água: 5 × 30; vertical: 2 × 30.
            let up = q * 150.0 * ((1.0 + cpi) + (0.4 + cpi));
            let along = q * 30.0 * (5.0 * (0.8 + 0.5) + 2.0 * (-(1.0 + cpi) + (0.4 + cpi)));
            assert!(
                (r.force_n[2] / up - 1.0).abs() < 1e-12,
                "{} {up}",
                r.force_n[2]
            );
            assert!(
                (r.force_n[0] / along - 1.0).abs() < 1e-9,
                "{} {along}",
                r.force_n[0]
            );
        }
    }

    #[test]
    fn incomplete_or_out_of_range_definitions_are_refused() {
        let code = |f: &dyn Fn(&mut WindDefinition)| {
            let mut w = building(0.0, 10.0, 10.0, 30.0);
            f(&mut w);
            w.patches("x", "vazio").unwrap_err().code
        };
        assert_eq!(
            code(&|w| w.basic_speed.reference.item.clear()),
            "wind_definition_invalid"
        );
        assert_eq!(
            code(&|w| w.internal[0].permeability.clear()),
            "wind_definition_invalid"
        );
        assert_eq!(
            code(&|w| w.zones[0].external.clear()),
            "wind_definition_invalid"
        );
        assert_eq!(
            code(&|w| w.zones[0].polygon_m[2][0] = 1.0),
            "wind_definition_invalid"
        );
        assert_eq!(
            code(&|w| w.profile = SpeedProfile::Table {
                points: vec![[20.0, 1.0]],
                interpolation: ProfileInterpolation::Linear
            }),
            "wind_profile_out_of_range"
        );
        assert_eq!(code(&|w| w.ground_z_m = 1.0), "wind_zone_below_ground");
        assert_eq!(
            building(0.0, 1.0, 1.0, 1.0)
                .patches("y", "vazio")
                .unwrap_err()
                .code,
            "wind_unknown_case"
        );
    }

    #[test]
    fn measured_pressure_keeps_its_unit() {
        let mut w = building(0.0, 10.0, 10.0, 4.0);
        w.zones.truncate(1);
        let force = |w: &WindDefinition| resultant(&w.patches("x", "vazio").unwrap()).force_n[0];
        for (value, unit) in [
            (980.665, PressureUnit::Pa),
            (0.980_665, PressureUnit::KPa),
            (100.0, PressureUnit::KgfPerM2),
        ] {
            w.zones[0].external = vec![at_x(ExternalPressure::Measured {
                value,
                unit,
                origin: origin(),
            })];
            assert!((force(&w) - 980.665 * 40.0).abs() < 1e-6);
        }
    }

    #[test]
    fn static_method_is_blocked_outside_its_domain() {
        let mut w = building(0.0, 10.0, 10.0, 30.0);
        assert_eq!(
            w.static_method().unwrap_err().code,
            "wind_static_domain_missing"
        );
        w.static_domain = Some(StaticDomain {
            minimum_frequency_hz: c(1.0),
            natural_frequency: None,
            technical_review: None,
        });
        assert_eq!(
            w.static_method().unwrap_err().code,
            "wind_natural_frequency_missing"
        );
        let set = |w: &mut WindDefinition, f: f64| {
            w.static_domain.as_mut().unwrap().natural_frequency = Some(DeclaredFrequency {
                value_hz: f,
                origin: origin(),
            })
        };
        set(&mut w, 1.0);
        assert!(w.static_method().unwrap().inside_domain);
        set(&mut w, 0.999);
        assert_eq!(
            w.static_method().unwrap_err().code,
            "wind_static_out_of_domain"
        );
        w.static_domain.as_mut().unwrap().technical_review = Some(TechnicalReview {
            responsible: "Eng. Ensaio".into(),
            justification: "estudo do teste".into(),
        });
        let check = w.static_method().unwrap();
        assert!(!check.inside_domain && check.reviewed_by.as_deref() == Some("Eng. Ensaio"));
    }
}
