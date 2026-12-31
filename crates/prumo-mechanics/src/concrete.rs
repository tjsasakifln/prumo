//! Reinforced concrete: declared materials, durability and the ultimate
//! resistance of a section under N, My and Mz (PRU-041 and PRU-042).
//!
//! Every strength factor, strain limit and cover is a declared coefficient.
//! The section uses the member local axes with the origin at the centroid of
//! the gross concrete: ε(y, z) = ε₀ + κy·z − κz·y, tension positive, with
//! N = ∫σ, My = ∫σ·z and Mz = −∫σ·y.
use crate::declared::{Coefficient, Refusal, ValueOrigin, refusal, text};
use serde::{Deserialize, Serialize};

pub const MAX_BARS: usize = 2_000;
pub const MAX_VERTICES: usize = 400;
/// Relative tolerance of the axial force and of the moment direction.
pub const SECTION_TOLERANCE: f64 = 1.0e-9;
const MAX_ITERATIONS: usize = 200;

/// Stress-strain diagram of concrete in compression:
/// σ = f·[1 − (1 − ε/εc2)^n] up to εc2, constant up to εcu.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteMaterial {
    pub name: String,
    /// Characteristic compressive strength (Pa).
    pub fck_pa: f64,
    pub fck_origin: ValueOrigin,
    /// Interval of fck for which the coefficients below hold (Pa).
    pub minimum_fck_pa: Coefficient,
    pub maximum_fck_pa: Coefficient,
    /// Mean minus characteristic strength (Pa).
    pub mean_increment_pa: Coefficient,
    /// f = factor·fck/γc.
    pub partial_factor: Coefficient,
    pub long_term_factor: Coefficient,
    /// fck(t)/fck(28 d) at the age of the verification.
    pub age_factor: Coefficient,
    pub age_days: f64,
    pub peak_strain: Coefficient,
    pub ultimate_strain: Coefficient,
    pub exponent: Coefficient,
    /// Tangent or secant modulus used in service (Pa).
    pub service_modulus_pa: Coefficient,
    /// Mean tensile strength in bending (Pa).
    pub tensile_strength_pa: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SteelMaterial {
    pub name: String,
    pub fyk_pa: f64,
    pub fyk_origin: ValueOrigin,
    pub partial_factor: Coefficient,
    pub modulus_pa: Coefficient,
    /// Largest tensile strain accepted at the ultimate limit state.
    pub ultimate_strain: Coefficient,
}

/// Exposure and cover, always visible with the results.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Durability {
    pub environment_class: String,
    pub class_origin: ValueOrigin,
    pub design_life_years: f64,
    /// Smallest nominal cover for the class (m).
    pub nominal_cover_m: Coefficient,
    /// Smallest fck for the class (Pa).
    pub minimum_fck_pa: Coefficient,
    /// Largest water-cement ratio for the class and the one specified.
    pub maximum_water_cement: Coefficient,
    pub specified_water_cement: f64,
}

/// Values derived from the declared ones, kept apart by meaning.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteStrengths {
    pub characteristic_pa: f64,
    pub mean_pa: f64,
    /// fck·age/γc, without the long term factor.
    pub design_pa: f64,
    /// Plateau of the diagram.
    pub diagram_pa: f64,
}

impl ConcreteMaterial {
    pub fn error(&self) -> Option<Refusal> {
        let bad =
            |code: &str, m: String| Some(refusal(code, format!("Concreto '{}': {m}.", self.name)));
        if !text(&self.name, 200) || !self.fck_origin.stated() {
            return bad(
                "concrete_invalid",
                "informe nome, fonte e justificativa do fck".into(),
            );
        }
        let small = 1.0e-9;
        let checks = [
            self.minimum_fck_pa
                .error("fck mínimo do domínio", 1.0e6, 2.0e8),
            self.maximum_fck_pa
                .error("fck máximo do domínio", 1.0e6, 2.0e8),
            self.mean_increment_pa
                .error("acréscimo para a resistência média", 0.0, 5.0e7),
            self.partial_factor
                .error("coeficiente de ponderação do concreto", 1.0, 3.0),
            self.long_term_factor
                .error("fator de carga mantida", 0.3, 1.0),
            self.age_factor.error("fator de idade", small, 2.0),
            self.peak_strain.error("deformação de pico", 1.0e-4, 1.0e-2),
            self.ultimate_strain
                .error("deformação última", 1.0e-4, 2.0e-2),
            self.exponent.error("expoente do diagrama", 1.0, 3.0),
            self.service_modulus_pa
                .error("módulo em serviço", 1.0e9, 1.0e11),
            self.tensile_strength_pa
                .error("resistência à tração na flexão", 0.0, 2.0e7),
        ];
        if let Some(e) = checks.into_iter().flatten().next() {
            return bad("concrete_invalid", e);
        }
        if self.ultimate_strain.value < self.peak_strain.value {
            return bad(
                "concrete_invalid",
                "deformação última menor que a de pico".into(),
            );
        }
        if !self.age_days.is_finite() || self.age_days <= 0.0 {
            return bad("concrete_invalid", "idade da verificação positiva".into());
        }
        if !(self.minimum_fck_pa.value..=self.maximum_fck_pa.value).contains(&self.fck_pa) {
            return bad(
                "concrete_out_of_domain",
                format!(
                    "fck de {:.2} MPa fora do domínio declarado, de {:.2} a {:.2} MPa",
                    self.fck_pa / 1e6,
                    self.minimum_fck_pa.value / 1e6,
                    self.maximum_fck_pa.value / 1e6
                ),
            );
        }
        None
    }
    pub fn strengths(&self) -> ConcreteStrengths {
        let design = self.fck_pa * self.age_factor.value / self.partial_factor.value;
        ConcreteStrengths {
            characteristic_pa: self.fck_pa,
            mean_pa: self.fck_pa + self.mean_increment_pa.value,
            design_pa: design,
            diagram_pa: design * self.long_term_factor.value,
        }
    }
}

impl SteelMaterial {
    pub fn error(&self) -> Option<Refusal> {
        let e = if !text(&self.name, 200) || !self.fyk_origin.stated() {
            Some("informe nome, fonte e justificativa do fyk".to_owned())
        } else if !self.fyk_pa.is_finite() || !(1.0e8..=2.5e9).contains(&self.fyk_pa) {
            Some("fyk fora de 100 a 2500 MPa".into())
        } else {
            self.partial_factor
                .error("coeficiente de ponderação do aço", 1.0, 3.0)
                .or_else(|| self.modulus_pa.error("módulo do aço", 1.0e10, 3.0e11))
                .or_else(|| {
                    self.ultimate_strain
                        .error("deformação última do aço", 1.0e-4, 0.2)
                })
        };
        e.map(|m| refusal("steel_invalid", format!("Aço '{}': {m}.", self.name)))
    }
    pub fn design_pa(&self) -> f64 {
        self.fyk_pa / self.partial_factor.value
    }
    fn stress(&self, strain: f64) -> f64 {
        let f = self.design_pa();
        (self.modulus_pa.value * strain).clamp(-f, f)
    }
}

impl Durability {
    pub fn error(&self, concrete: &ConcreteMaterial) -> Option<Refusal> {
        let bad = |code: &str, m: String| {
            Some(refusal(
                code,
                format!("Durabilidade, classe '{}': {m}.", self.environment_class),
            ))
        };
        if !text(&self.environment_class, 200)
            || !self.class_origin.stated()
            || !self.design_life_years.is_finite()
            || self.design_life_years <= 0.0
        {
            return bad(
                "durability_invalid",
                "informe a classe ambiental com origem e a vida útil de projeto".into(),
            );
        }
        let checks = [
            self.nominal_cover_m
                .error("cobrimento nominal (m)", 0.001, 0.3),
            self.minimum_fck_pa
                .error("fck mínimo da classe", 1.0e6, 2.0e8),
            self.maximum_water_cement
                .error("relação água-cimento máxima", 0.1, 1.5),
        ];
        if let Some(e) = checks.into_iter().flatten().next() {
            return bad("durability_invalid", e);
        }
        if concrete.fck_pa < self.minimum_fck_pa.value {
            return bad(
                "durability_strength",
                format!(
                    "fck de {:.1} MPa abaixo do mínimo de {:.1} MPa",
                    concrete.fck_pa / 1e6,
                    self.minimum_fck_pa.value / 1e6
                ),
            );
        }
        if !self.specified_water_cement.is_finite()
            || self.specified_water_cement <= 0.0
            || self.specified_water_cement > self.maximum_water_cement.value
        {
            return bad(
                "durability_water_cement",
                format!(
                    "relação água-cimento de {} acima do máximo de {}",
                    self.specified_water_cement, self.maximum_water_cement.value
                ),
            );
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bar {
    pub y_m: f64,
    pub z_m: f64,
    pub diameter_m: f64,
}

impl Bar {
    pub fn area(&self) -> f64 {
        std::f64::consts::PI * self.diameter_m * self.diameter_m / 4.0
    }
}

/// Outline and openings in the axes of the member, any orientation; the
/// origin is moved to the centroid by [`Section::new`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionGeometry {
    pub outline_m: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub openings_m: Vec<Vec<[f64; 2]>>,
    pub bars: Vec<Bar>,
    /// Takes out the concrete displaced by the bars.
    pub deduct_bar_area: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Forces {
    /// Tension positive (N).
    pub n: f64,
    pub my: f64,
    pub mz: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrainPlane {
    pub axial: f64,
    /// 1/m, with the sense of My and Mz.
    pub curvature_y: f64,
    pub curvature_z: f64,
}

impl StrainPlane {
    pub fn at(&self, y: f64, z: f64) -> f64 {
        self.axial + self.curvature_y * z - self.curvature_z * y
    }
}

/// What limits the resistance.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureMode {
    /// The tension steel reaches its ultimate strain.
    SteelStrain,
    /// The compressed edge reaches the ultimate strain, with tension in the section.
    ConcreteStrain,
    /// The whole section is compressed.
    FullCompression,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionCapacity {
    pub demand: Forces,
    /// Same axial force and same moment direction as the demand.
    pub resistance: Forces,
    /// Demand over resistance: ≤ 1 satisfies.
    pub utilisation: f64,
    pub mode: FailureMode,
    pub strain: StrainPlane,
    /// Depth of the neutral axis from the compressed edge over the effective
    /// depth; absent when the section has no neutral axis inside.
    pub neutral_axis_ratio: Option<f64>,
    pub effective_depth_m: f64,
    /// Bars beyond the design yield strain in tension.
    pub yielded_bars: usize,
    pub iterations: usize,
    pub axial_residual: f64,
}

pub struct Section<'a> {
    geometry: SectionGeometry,
    concrete: &'a ConcreteMaterial,
    steel: &'a SteelMaterial,
    pub area_m2: f64,
    pub centroid_m: [f64; 2],
    /// Multiplies the strains of the diagram (1 + φ), for sustained loads.
    pub creep: f64,
}

fn ring(p: &[[f64; 2]]) -> (f64, f64, f64) {
    let (mut a, mut sy, mut sz) = (0.0, 0.0, 0.0);
    for i in 0..p.len() {
        let ([y0, z0], [y1, z1]) = (p[i], p[(i + 1) % p.len()]);
        let c = y0 * z1 - y1 * z0;
        a += c / 2.0;
        sy += (y0 + y1) * c / 6.0;
        sz += (z0 + z1) * c / 6.0;
    }
    if a < 0.0 { (-a, -sy, -sz) } else { (a, sy, sz) }
}

fn inside(p: &[[f64; 2]], [y, z]: [f64; 2]) -> bool {
    let mut odd = false;
    for i in 0..p.len() {
        let ([y0, z0], [y1, z1]) = (p[i], p[(i + 1) % p.len()]);
        if (z0 > z) != (z1 > z) && y < y0 + (z - z0) / (z1 - z0) * (y1 - y0) {
            odd = !odd;
        }
    }
    odd
}

fn edge_distance(p: &[[f64; 2]], [y, z]: [f64; 2]) -> f64 {
    (0..p.len())
        .map(|i| {
            let ([y0, z0], [y1, z1]) = (p[i], p[(i + 1) % p.len()]);
            let (dy, dz) = (y1 - y0, z1 - z0);
            let l2 = dy * dy + dz * dz;
            let t = if l2 > 0.0 {
                (((y - y0) * dy + (z - z0) * dz) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (y - y0 - t * dy).hypot(z - z0 - t * dz)
        })
        .fold(f64::INFINITY, f64::min)
}

fn simple(p: &[[f64; 2]]) -> bool {
    let n = p.len();
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    (0..n).all(|i| {
        (i + 2..n).filter(|j| (j + 1) % n != i).all(|j| {
            let (a, b, c, d) = (p[i], p[(i + 1) % n], p[j], p[(j + 1) % n]);
            !(cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0)
        })
    })
}

const GAUSS: [(f64, f64); 6] = [
    (-0.932_469_514_203_152, 0.171_324_492_379_170_35),
    (-0.661_209_386_466_264_5, 0.360_761_573_048_138_6),
    (-0.238_619_186_083_196_9, 0.467_913_934_572_691),
    (0.238_619_186_083_196_9, 0.467_913_934_572_691),
    (0.661_209_386_466_264_5, 0.360_761_573_048_138_6),
    (0.932_469_514_203_152, 0.171_324_492_379_170_35),
];

impl<'a> Section<'a> {
    pub fn new(
        mut geometry: SectionGeometry,
        concrete: &'a ConcreteMaterial,
        steel: &'a SteelMaterial,
    ) -> Result<Self, Refusal> {
        let bad = |m: &str| {
            Err(refusal(
                "concrete_section_invalid",
                format!("Seção de concreto: {m}."),
            ))
        };
        if let Some(e) = concrete.error().or_else(|| steel.error()) {
            return Err(e);
        }
        let rings = || std::iter::once(&geometry.outline_m).chain(&geometry.openings_m);
        if rings().any(|r| r.len() < 3)
            || rings().map(Vec::len).sum::<usize>() > MAX_VERTICES
            || rings()
                .flatten()
                .flatten()
                .any(|v| !v.is_finite() || v.abs() > 100.0)
        {
            return bad("contornos com 3 ou mais vértices finitos, até 400 no total");
        }
        if rings().any(|r| !simple(r)) {
            return bad("contorno que se cruza");
        }
        if geometry
            .openings_m
            .iter()
            .any(|o| o.iter().any(|v| !inside(&geometry.outline_m, *v)))
        {
            return bad("abertura fora do contorno");
        }
        if geometry.bars.is_empty() || geometry.bars.len() > MAX_BARS {
            return bad("informe de 1 a 2000 barras");
        }
        for b in &geometry.bars {
            if !b.y_m.is_finite()
                || !b.z_m.is_finite()
                || !b.diameter_m.is_finite()
                || !(1.0e-3..=0.1).contains(&b.diameter_m)
            {
                return bad("barra com posição finita e diâmetro de 1 a 100 mm");
            }
            let p = [b.y_m, b.z_m];
            let r = b.diameter_m / 2.0;
            if !inside(&geometry.outline_m, p)
                || edge_distance(&geometry.outline_m, p) < r
                || geometry
                    .openings_m
                    .iter()
                    .any(|o| inside(o, p) || edge_distance(o, p) < r)
            {
                return bad("barra fora do concreto");
            }
        }
        for (i, a) in geometry.bars.iter().enumerate() {
            if geometry.bars[i + 1..].iter().any(|b| {
                (a.y_m - b.y_m).hypot(a.z_m - b.z_m)
                    < (a.diameter_m + b.diameter_m) / 2.0 * (1.0 - 1e-9)
            }) {
                return bad("barras sobrepostas");
            }
        }
        let (mut a, mut sy, mut sz) = ring(&geometry.outline_m);
        for o in &geometry.openings_m {
            let (ao, yo, zo) = ring(o);
            a -= ao;
            sy -= yo;
            sz -= zo;
        }
        if a <= 1.0e-6 {
            return bad("área nula");
        }
        let c = [sy / a, sz / a];
        for v in geometry
            .outline_m
            .iter_mut()
            .chain(geometry.openings_m.iter_mut().flatten())
        {
            v[0] -= c[0];
            v[1] -= c[1];
        }
        for b in &mut geometry.bars {
            b.y_m -= c[0];
            b.z_m -= c[1];
        }
        Ok(Self {
            geometry,
            concrete,
            steel,
            area_m2: a,
            centroid_m: c,
            creep: 1.0,
        })
    }

    pub fn geometry(&self) -> &SectionGeometry {
        &self.geometry
    }
    pub fn steel_area(&self) -> f64 {
        self.geometry.bars.iter().map(Bar::area).sum()
    }

    /// Force of the whole section times its largest dimension: the size of the
    /// moments it works with.
    pub fn moment_scale(&self) -> f64 {
        let size = self
            .geometry
            .outline_m
            .iter()
            .map(|v| v[0].hypot(v[1]))
            .fold(0.0, f64::max);
        size * (self.area_m2 * self.concrete.strengths().diagram_pa
            + self.steel_area() * self.steel.design_pa())
    }

    /// Smallest distance from the surface of a bar to the face of the
    /// concrete, less the stirrup.
    pub fn cover(&self, stirrup_m: f64) -> f64 {
        let g = &self.geometry;
        g.bars
            .iter()
            .map(|b| {
                let p = [b.y_m, b.z_m];
                std::iter::once(&g.outline_m)
                    .chain(&g.openings_m)
                    .map(|r| edge_distance(r, p))
                    .fold(f64::INFINITY, f64::min)
                    - b.diameter_m / 2.0
            })
            .fold(f64::INFINITY, f64::min)
            - stirrup_m
    }

    fn concrete_stress(&self, strain: f64) -> f64 {
        let e = -strain / self.creep;
        if e <= 0.0 {
            return 0.0;
        }
        let f = self.concrete.strengths().diagram_pa;
        let peak = self.concrete.peak_strain.value;
        -if e >= peak {
            f
        } else {
            f * (1.0 - (1.0 - e / peak).powf(self.concrete.exponent.value))
        }
    }

    /// Internal forces of a strain plane.
    pub fn internal(&self, p: &StrainPlane) -> Forces {
        let mut out = Forces::default();
        let k = p.curvature_y.hypot(p.curvature_z);
        // s grows in the direction of the tension; the strain is ε₀ + k·s.
        let (cy, cz) = if k > 0.0 {
            (-p.curvature_z / k, p.curvature_y / k)
        } else {
            (0.0, 1.0)
        };
        let to = |v: [f64; 2]| [cy * v[0] + cz * v[1], -cz * v[0] + cy * v[1]];
        let rings: Vec<(f64, Vec<[f64; 2]>)> = std::iter::once((1.0, &self.geometry.outline_m))
            .chain(self.geometry.openings_m.iter().map(|o| (-1.0, o)))
            .map(|(sign, r)| (sign, r.iter().map(|v| to(*v)).collect()))
            .collect();
        let mut cuts: Vec<f64> = rings
            .iter()
            .flat_map(|(_, r)| r.iter().map(|v| v[0]))
            .collect();
        let (low, high) = cuts
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(*v), b.max(*v))
            });
        if k > 0.0 {
            for e in [0.0, -self.concrete.peak_strain.value * self.creep] {
                let s = (e - p.axial) / k;
                if s > low && s < high {
                    cuts.push(s);
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        let (mut n, mut ms, mut mt) = (0.0, 0.0, 0.0);
        for w in cuts.windows(2) {
            let half = (w[1] - w[0]) / 2.0;
            if half <= 1.0e-14 || self.concrete_stress(p.axial + k * (w[0] + half)) == 0.0 {
                continue;
            }
            for (x, weight) in GAUSS {
                let s = w[0] + half * (1.0 + x);
                let stress = self.concrete_stress(p.axial + k * s) * weight * half;
                for (sign, r) in &rings {
                    let mut t: Vec<f64> = (0..r.len())
                        .filter_map(|i| {
                            let (a, b) = (r[i], r[(i + 1) % r.len()]);
                            ((a[0] > s) != (b[0] > s))
                                .then(|| a[1] + (s - a[0]) / (b[0] - a[0]) * (b[1] - a[1]))
                        })
                        .collect();
                    t.sort_by(f64::total_cmp);
                    for c in t.as_chunks::<2>().0 {
                        let f = sign * stress * (c[1] - c[0]);
                        n += f;
                        ms += f * s;
                        mt += f * (c[0] + c[1]) / 2.0;
                    }
                }
            }
        }
        out.n = n;
        // y = cy·s − cz·t and z = cz·s + cy·t.
        out.my = cz * ms + cy * mt;
        out.mz = -(cy * ms - cz * mt);
        for b in &self.geometry.bars {
            let e = p.at(b.y_m, b.z_m);
            let mut stress = self.steel.stress(e);
            if self.geometry.deduct_bar_area {
                stress -= self.concrete_stress(e);
            }
            let f = stress * b.area();
            out.n += f;
            out.my += f * b.z_m;
            out.mz -= f * b.y_m;
        }
        out
    }

    /// Ultimate strain plane for a bending direction: `t` runs from uniform
    /// tension (0) to uniform compression (3).
    fn ultimate(&self, angle: f64, t: f64) -> (StrainPlane, FailureMode) {
        // (cy, cz): direction of the tension.
        let (cy, cz) = (-angle.sin(), angle.cos());
        let along = |y: f64, z: f64| cy * y + cz * z;
        let (low, high) = self
            .geometry
            .outline_m
            .iter()
            .map(|v| along(v[0], v[1]))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), s| {
                (a.min(s), b.max(s))
            });
        let bar = self
            .geometry
            .bars
            .iter()
            .map(|b| along(b.y_m, b.z_m))
            .fold(f64::NEG_INFINITY, f64::max);
        let su = self.steel.ultimate_strain.value;
        let c2 = self.concrete.peak_strain.value * self.creep;
        let cu = self.concrete.ultimate_strain.value * self.creep;
        // Strain at the compressed edge (`low`) and slope.
        let (edge, slope, mode) = if t < 1.0 {
            let e = su + t * (-cu - su);
            (e, (su - e) / (bar - low), FailureMode::SteelStrain)
        } else if t < 2.0 {
            let start = (su + cu) / (bar - low);
            let end = cu / (high - low);
            (
                -cu,
                start + (t - 1.0) * (end - start),
                FailureMode::ConcreteStrain,
            )
        } else {
            let u = t - 2.0;
            let pivot = (1.0 - c2 / cu) * (high - low);
            let edge = -cu + u * (cu - c2);
            let slope = if pivot > 0.0 {
                (-c2 - edge) / pivot
            } else {
                cu / (high - low) * (1.0 - u)
            };
            (edge, slope, FailureMode::FullCompression)
        };
        let k = slope;
        (
            StrainPlane {
                axial: edge - k * low,
                curvature_y: k * cz,
                curvature_z: -k * cy,
            },
            mode,
        )
    }

    /// Resistance with axial force `n` in one bending direction.
    fn at_axial(
        &self,
        angle: f64,
        n: f64,
        scale: f64,
    ) -> (Forces, StrainPlane, FailureMode, usize) {
        let tolerance = SECTION_TOLERANCE * scale;
        let value = |t: f64| self.internal(&self.ultimate(angle, t).0).n - n;
        // The axial force falls along `t`; breakpoints split the smooth parts.
        let (mut a, mut b) = (0.0_f64, 3.0_f64);
        let (mut fa, mut fb) = (value(a), value(b));
        let mut count = 2;
        for t in [1.0, 2.0] {
            if t > a && t < b {
                let f = value(t);
                count += 1;
                if f >= 0.0 {
                    (a, fa) = (t, f);
                } else {
                    (b, fb) = (t, f);
                }
            }
        }
        let mut found = if fa.abs() <= tolerance { a } else { b };
        let mut side = 0;
        while count < MAX_ITERATIONS
            && fa.abs() > tolerance
            && fb.abs() > tolerance
            && b - a > 1.0e-15
        {
            // Every fourth step halves the interval: it always converges.
            let m = if count % 4 == 0 {
                (a + b) / 2.0
            } else {
                (a * fb - b * fa) / (fb - fa)
            };
            let f = value(m);
            count += 1;
            found = m;
            if f.abs() <= tolerance {
                break;
            }
            if f > 0.0 {
                (a, fa) = (m, f);
                if side == 1 {
                    fb /= 2.0;
                }
                side = 1;
            } else {
                (b, fb) = (m, f);
                if side == -1 {
                    fa /= 2.0;
                }
                side = -1;
            }
        }
        let (p, mode) = self.ultimate(angle, found);
        (self.internal(&p), p, mode, count)
    }

    /// Largest tension and largest compression of the section (N).
    pub fn axial_limits(&self) -> [f64; 2] {
        [
            self.internal(&self.ultimate(0.0, 0.0).0).n,
            self.internal(&self.ultimate(0.0, 3.0).0).n,
        ]
    }

    /// Resistance along the direction of the moment of the demand, with its
    /// axial force. N, My and Mz must come from the same combination.
    pub fn capacity(&self, demand: Forces) -> Result<SectionCapacity, Refusal> {
        if ![demand.n, demand.my, demand.mz]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(refusal(
                "concrete_demand_invalid",
                "Esforços solicitantes não finitos.",
            ));
        }
        let [tension, compression] = self.axial_limits();
        let scale = tension.max(-compression);
        let size = self
            .geometry
            .outline_m
            .iter()
            .map(|v| v[0].hypot(v[1]))
            .fold(0.0, f64::max);
        let m = demand.my.hypot(demand.mz);
        if demand.n > tension || demand.n < compression {
            let limit = if demand.n > 0.0 { tension } else { compression };
            return Ok(self.report(
                demand,
                Forces {
                    n: limit,
                    my: 0.0,
                    mz: 0.0,
                },
                demand.n / limit,
                self.ultimate(0.0, if demand.n > 0.0 { 0.0 } else { 3.0 }),
                0,
                0.0,
            ));
        }
        // Without moment the axial force alone gives the use of the section.
        if m <= 1.0e-9 * scale * size {
            let limit = if demand.n > 0.0 { tension } else { compression };
            return Ok(self.report(
                demand,
                Forces {
                    n: limit,
                    my: 0.0,
                    mz: 0.0,
                },
                demand.n / limit,
                self.ultimate(0.0, if demand.n > 0.0 { 0.0 } else { 3.0 }),
                0,
                0.0,
            ));
        }
        let target = demand.mz.atan2(demand.my);
        // Angle between the resisting moment and the demand, in (−π, π].
        let error = |angle: f64| {
            let r = self.at_axial(angle, demand.n, scale);
            let d = r.0.mz.atan2(r.0.my) - target;
            (d.sin().atan2(d.cos()), r)
        };
        let mut total = 0;
        // Secant from the direction of the demand: enough in most sections.
        let mut quick = None;
        let (mut p0, mut e0) = (target, error(target).0);
        let mut p1 = target - e0;
        for _ in 0..25 {
            if e0.abs() <= SECTION_TOLERANCE {
                quick = Some(p0);
                break;
            }
            let e1 = error(p1).0;
            let next = p1 - e1 * (p1 - p0) / (e1 - e0);
            (p0, e0) = (p1, e1);
            if !next.is_finite() || (next - target).abs() > 1.6 {
                break;
            }
            p1 = next;
        }
        // The resistance turns with the neutral axis: march until it brackets.
        let steps = 72;
        let step = 2.0 * std::f64::consts::PI / f64::from(steps);
        let mut best: Option<(f64, f64, f64)> = None;
        let mut previous = error(target).0;
        if let Some(a) = quick {
            best = Some((a, a, 0.0));
        }
        let mut angles = (target, target);
        let mut other = previous;
        for _ in 0..steps / 2 {
            if best.is_some() {
                break;
            }
            let up = angles.0 + step;
            let e = error(up).0;
            if previous * e <= 0.0 && (previous - e).abs() < 1.5 {
                best = Some((angles.0, up, previous));
                break;
            }
            (angles.0, previous) = (up, e);
            let down = angles.1 - step;
            let e = error(down).0;
            if other * e <= 0.0 && (other - e).abs() < 1.5 {
                best = Some((angles.1, down, other));
                break;
            }
            (angles.1, other) = (down, e);
        }
        let Some((mut a, mut b, mut fa)) = best else {
            return Err(refusal(
                "concrete_section_not_converged",
                "A direção resistente não foi encontrada para estes esforços.",
            ));
        };
        let mut mid = (a + b) / 2.0;
        for _ in 0..MAX_ITERATIONS {
            mid = (a + b) / 2.0;
            let (e, r) = error(mid);
            total += r.3;
            if e.abs() <= SECTION_TOLERANCE || (b - a).abs() <= 1.0e-15 {
                break;
            }
            if fa * e > 0.0 {
                a = mid;
                fa = e;
            } else {
                b = mid;
            }
        }
        let (r, p, mode, _) = self.at_axial(mid, demand.n, scale);
        let residual = (r.n - demand.n).abs() / scale;
        let resisting = r.my.hypot(r.mz);
        // The neutral axis jumps where the resistance has a corner; the
        // direction then has a plateau and the residual says so.
        let deviation = ((r.my * demand.mz - r.mz * demand.my) / (resisting * m)).abs();
        if residual > 1.0e-6 || deviation > 1.0e-6 || resisting <= 0.0 {
            return Err(refusal(
                "concrete_section_not_converged",
                format!(
                    "A seção não convergiu (força normal {residual:.1e}, direção {deviation:.1e})."
                ),
            ));
        }
        Ok(self.report(demand, r, m / resisting, (p, mode), total, residual))
    }

    fn report(
        &self,
        demand: Forces,
        resistance: Forces,
        utilisation: f64,
        (strain, mode): (StrainPlane, FailureMode),
        iterations: usize,
        residual: f64,
    ) -> SectionCapacity {
        let k = strain.curvature_y.hypot(strain.curvature_z);
        let (cy, cz) = if k > 0.0 {
            (-strain.curvature_z / k, strain.curvature_y / k)
        } else {
            (0.0, 1.0)
        };
        let low = self
            .geometry
            .outline_m
            .iter()
            .map(|v| cy * v[0] + cz * v[1])
            .fold(f64::INFINITY, f64::min);
        let high = self
            .geometry
            .outline_m
            .iter()
            .map(|v| cy * v[0] + cz * v[1])
            .fold(f64::NEG_INFINITY, f64::max);
        // Effective depth: centroid of the bars in tension.
        let (mut area, mut moment) = (0.0, 0.0);
        let mut yielded = 0;
        let fy = self.steel.design_pa() / self.steel.modulus_pa.value;
        for b in &self.geometry.bars {
            let e = strain.at(b.y_m, b.z_m);
            if e > 0.0 {
                area += b.area();
                moment += b.area() * (cy * b.y_m + cz * b.z_m);
            }
            if e >= fy {
                yielded += 1;
            }
        }
        let depth = if area > 0.0 {
            moment / area - low
        } else {
            high - low
        };
        let axis = if k > 0.0 {
            -strain.axial / k - low
        } else {
            f64::INFINITY
        };
        SectionCapacity {
            demand,
            resistance,
            utilisation,
            mode,
            strain,
            neutral_axis_ratio: (k > 0.0 && axis >= 0.0 && axis <= high - low)
                .then(|| axis / depth),
            effective_depth_m: depth,
            yielded_bars: yielded,
            iterations,
            axial_residual: residual,
        }
    }

    /// Moment for a curvature about one direction, in equilibrium with `n`.
    /// `None` when no axial strain within the limits balances it.
    pub fn moment_at(
        &self,
        n: f64,
        curvature_y: f64,
        curvature_z: f64,
    ) -> Option<(Forces, StrainPlane)> {
        let plane = |axial| StrainPlane {
            axial,
            curvature_y,
            curvature_z,
        };
        let values: Vec<f64> = self
            .geometry
            .outline_m
            .iter()
            .map(|v| plane(0.0).at(v[0], v[1]))
            .collect();
        let (low, high) = values
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(*v), b.max(*v))
            });
        let bar = self
            .geometry
            .bars
            .iter()
            .map(|b| plane(0.0).at(b.y_m, b.z_m))
            .fold(f64::NEG_INFINITY, f64::max);
        let (c2, cu) = (
            self.concrete.peak_strain.value * self.creep,
            self.concrete.ultimate_strain.value * self.creep,
        );
        // Limits of the axial strain: edge at εcu, pivot of full compression
        // at εc2, bars at their ultimate strain.
        let pivot = low + (1.0 - c2 / cu) * (high - low);
        let mut a = (-cu - low).max(-c2 - pivot);
        let mut b = self.steel.ultimate_strain.value - bar;
        if a > b {
            return None;
        }
        let f = |e| self.internal(&plane(e)).n - n;
        let scale = self.area_m2 * self.concrete.strengths().diagram_pa
            + self.steel_area() * self.steel.design_pa();
        if f(a) > SECTION_TOLERANCE * scale || f(b) < -SECTION_TOLERANCE * scale {
            return None;
        }
        // Regula falsi with the Illinois correction; the force grows with ε₀.
        let (mut fa, mut fb) = (f(a), f(b));
        let mut found = if fa.abs() <= SECTION_TOLERANCE * scale {
            a
        } else {
            b
        };
        let mut side = 0;
        for _ in 0..MAX_ITERATIONS {
            if fa.abs() <= SECTION_TOLERANCE * scale || fb.abs() <= SECTION_TOLERANCE * scale {
                break;
            }
            let m = (a * fb - b * fa) / (fb - fa);
            let v = f(m);
            found = m;
            if v.abs() <= SECTION_TOLERANCE * scale || (b - a).abs() < 1.0e-17 {
                break;
            }
            if v < 0.0 {
                (a, fa) = (m, v);
                if side == -1 {
                    fb /= 2.0;
                }
                side = -1;
            } else {
                (b, fb) = (m, v);
                if side == 1 {
                    fa /= 2.0;
                }
                side = 1;
            }
        }
        let p = plane(found);
        Some((self.internal(&p), p))
    }

    /// Transformed section in service under pure bending about local y or z:
    /// (uncracked inertia, cracked inertia, cracking moment). `sagging` is the
    /// sign of the moment.
    pub fn service_inertias(
        &self,
        about_y: bool,
        sagging: bool,
    ) -> Result<ServiceInertias, Refusal> {
        let ec = self.concrete.service_modulus_pa.value;
        let ratio = self.steel.modulus_pa.value / ec;
        // Turn the section so that s grows towards the tension.
        let sign = if sagging { 1.0 } else { -1.0 };
        let s = |y: f64, z: f64| if about_y { sign * z } else { -sign * y };
        let t = |y: f64, z: f64| if about_y { -sign * y } else { -sign * z };
        let rings: Vec<(f64, Vec<[f64; 2]>)> = std::iter::once((1.0, &self.geometry.outline_m))
            .chain(self.geometry.openings_m.iter().map(|o| (-1.0, o)))
            .map(|(k, r)| {
                (
                    k,
                    r.iter().map(|v| [s(v[0], v[1]), t(v[0], v[1])]).collect(),
                )
            })
            .collect();
        let bars: Vec<(f64, f64)> = self
            .geometry
            .bars
            .iter()
            .map(|b| (s(b.y_m, b.z_m), b.area()))
            .collect();
        let low = rings[0]
            .1
            .iter()
            .map(|v| v[0])
            .fold(f64::INFINITY, f64::min);
        let high = rings[0]
            .1
            .iter()
            .map(|v| v[0])
            .fold(f64::NEG_INFINITY, f64::max);
        // Area, first and second moments of the concrete with s ≤ limit.
        let concrete = |limit: f64| {
            let mut out = [0.0; 3];
            let mut cuts: Vec<f64> = rings
                .iter()
                .flat_map(|(_, r)| r.iter().map(|v| v[0]))
                .filter(|v| *v < limit)
                .collect();
            cuts.push(limit);
            cuts.sort_by(f64::total_cmp);
            for w in cuts.windows(2) {
                let half = (w[1] - w[0]) / 2.0;
                for (x, weight) in GAUSS {
                    let at = w[0] + half * (1.0 + x);
                    for (sign, r) in &rings {
                        let mut c: Vec<f64> = (0..r.len())
                            .filter_map(|i| {
                                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                                ((a[0] > at) != (b[0] > at))
                                    .then(|| a[1] + (at - a[0]) / (b[0] - a[0]) * (b[1] - a[1]))
                            })
                            .collect();
                        c.sort_by(f64::total_cmp);
                        for c in c.as_chunks::<2>().0 {
                            let f = sign * (c[1] - c[0]) * weight * half;
                            out[0] += f;
                            out[1] += f * at;
                            out[2] += f * at * at;
                        }
                    }
                }
            }
            out
        };
        // First moment about the axis `x` of concrete above it and steel.
        let balance = |x: f64| {
            let c = concrete(x);
            c[1] - x * c[0]
                + bars
                    .iter()
                    .map(|(at, a)| (ratio - f64::from(u8::from(*at < x))) * a * (at - x))
                    .sum::<f64>()
        };
        let (mut a, mut b) = (low, high);
        for _ in 0..MAX_ITERATIONS {
            let m = (a + b) / 2.0;
            if balance(m) > 0.0 { a = m } else { b = m }
        }
        let x = (a + b) / 2.0;
        let c = concrete(x);
        let cracked = c[2] - 2.0 * x * c[1]
            + x * x * c[0]
            + bars
                .iter()
                .map(|(at, a)| (ratio - f64::from(u8::from(*at < x))) * a * (at - x) * (at - x))
                .sum::<f64>();
        let g = concrete(high);
        let area = g[0] + bars.iter().map(|(_, a)| (ratio - 1.0) * a).sum::<f64>();
        let centre = (g[1]
            + bars
                .iter()
                .map(|(at, a)| (ratio - 1.0) * a * at)
                .sum::<f64>())
            / area;
        let uncracked = g[2] - 2.0 * centre * g[1]
            + centre * centre * g[0]
            + bars
                .iter()
                .map(|(at, a)| (ratio - 1.0) * a * (at - centre) * (at - centre))
                .sum::<f64>();
        let gross_centre = g[1] / g[0];
        let gross = g[2] - gross_centre * g[1];
        if ![cracked, uncracked, gross]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
        {
            return Err(refusal(
                "concrete_service_section",
                "Inércias em serviço não puderam ser calculadas.",
            ));
        }
        Ok(ServiceInertias {
            gross_m4: gross,
            uncracked_m4: uncracked,
            cracked_m4: cracked,
            cracked_axis_m: x - low,
            cracking_moment_nm: self.concrete.tensile_strength_pa.value * gross
                / (high - gross_centre),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceInertias {
    pub gross_m4: f64,
    pub uncracked_m4: f64,
    pub cracked_m4: f64,
    /// Depth of the neutral axis of the cracked section.
    pub cracked_axis_m: f64,
    pub cracking_moment_nm: f64,
}

impl ServiceInertias {
    /// Branson's interpolation, `(Mr/Ma)^m·Ig + [1 − (Mr/Ma)^m]·Icr ≤ Ig`,
    /// with the exponent declared.
    pub fn effective(&self, moment: f64, exponent: f64) -> f64 {
        let r = self.cracking_moment_nm / moment.abs();
        if r >= 1.0 {
            return self.gross_m4;
        }
        let k = r.powf(exponent);
        (k * self.gross_m4 + (1.0 - k) * self.cracked_m4).min(self.gross_m4)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::declared::NormReference;

    pub fn c(value: f64) -> Coefficient {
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
    pub fn origin() -> ValueOrigin {
        ValueOrigin {
            source: "ensaio".into(),
            justification: "valor do teste".into(),
        }
    }
    pub fn concrete() -> ConcreteMaterial {
        ConcreteMaterial {
            name: "C30 do ensaio".into(),
            fck_pa: 30.0e6,
            fck_origin: origin(),
            minimum_fck_pa: c(20.0e6),
            maximum_fck_pa: c(50.0e6),
            mean_increment_pa: c(8.0e6),
            partial_factor: c(1.5),
            long_term_factor: c(0.8),
            age_factor: c(1.0),
            age_days: 28.0,
            peak_strain: c(0.002),
            ultimate_strain: c(0.0035),
            exponent: c(2.0),
            service_modulus_pa: c(25.0e9),
            tensile_strength_pa: c(3.0e6),
        }
    }
    pub fn steel() -> SteelMaterial {
        SteelMaterial {
            name: "Aço do ensaio".into(),
            fyk_pa: 500.0e6,
            fyk_origin: origin(),
            partial_factor: c(1.25),
            modulus_pa: c(200.0e9),
            ultimate_strain: c(0.01),
        }
    }
    pub fn rectangle(b: f64, h: f64) -> Vec<[f64; 2]> {
        vec![[0.0, 0.0], [b, 0.0], [b, h], [0.0, h]]
    }
    fn bar(y: f64, z: f64, d: f64) -> Bar {
        Bar {
            y_m: y,
            z_m: z,
            diameter_m: d,
        }
    }
    fn beam() -> SectionGeometry {
        // z para cima: My > 0 traciona o topo; as barras de tração do
        // momento positivo de vão ficam embaixo.
        SectionGeometry {
            outline_m: rectangle(0.2, 0.5),
            openings_m: vec![],
            bars: vec![bar(0.05, 0.05, 0.02), bar(0.15, 0.05, 0.02)],
            deduct_bar_area: false,
        }
    }
    fn close(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol * b.abs().max(1e-12), "{a} != {b}");
    }

    /// Flexão simples à mão: parábola-retângulo com fc = 16 MPa,
    /// área relativa 17/21 e braço 33/238 · ... do bloco completo.
    #[test]
    fn simple_bending_matches_the_hand_solution() {
        let (concrete, steel) = (concrete(), steel());
        let mut g = beam();
        // 25 mm: neutral axis in domain 3.
        g.bars.iter_mut().for_each(|b| b.diameter_m = 0.025);
        let s = Section::new(g, &concrete, &steel).unwrap();
        let area = 2.0 * std::f64::consts::PI * 0.0125 * 0.0125;
        let force = area * 400.0e6;
        // Com εcu na borda: C = b·x·fc·(1 − εc2/(3·εcu)).
        let k1 = 1.0 - 0.002 / (3.0 * 0.0035);
        let x = force / (0.2 * 16.0e6 * k1);
        // Centro do bloco: ∫ em ξ = ε/εcu, com r = εc2/εcu.
        let r: f64 = 0.002 / 0.0035;
        let first = 0.5 * (1.0 - r * r) + r * r * (2.0 / 3.0 - 0.25);
        let k2 = 1.0 - first / k1;
        let d = 0.45;
        assert!(
            0.0035 * (d - x) / x < 0.01 && 0.0035 * (d - x) / x > 0.002,
            "domínio 3"
        );
        let expected = force * (d - k2 * x);
        let r = s
            .capacity(Forces {
                n: 0.0,
                my: -100.0e3,
                mz: 0.0,
            })
            .unwrap();
        close(-r.resistance.my, expected, 1e-7);
        assert!(r.resistance.mz.abs() < 1e-6 * expected && r.axial_residual < 1e-8);
        close(r.utilisation, 100.0e3 / expected, 1e-7);
        close(r.neutral_axis_ratio.unwrap(), x / d, 1e-6);
        close(r.effective_depth_m, d, 1e-12);
        assert_eq!((r.mode, r.yielded_bars), (FailureMode::ConcreteStrain, 2));
        // Momento contrário: barras no lado comprimido, resistência mínima.
        assert!(
            s.capacity(Forces {
                n: 0.0,
                my: 100.0e3,
                mz: 0.0
            })
            .unwrap()
            .resistance
            .my < 0.3 * expected
        );
    }

    fn column(side: f64) -> SectionGeometry {
        let (a, b) = (0.05, side - 0.05);
        SectionGeometry {
            outline_m: rectangle(side, side),
            openings_m: vec![],
            bars: vec![
                bar(a, a, 0.02),
                bar(b, a, 0.02),
                bar(b, b, 0.02),
                bar(a, b, 0.02),
            ],
            deduct_bar_area: true,
        }
    }

    /// Compressão centrada: tudo em εc2, com o aço em E·εc2 = 400 MPa.
    #[test]
    fn centred_axial_force_matches_the_hand_sum() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(column(0.3), &concrete, &steel).unwrap();
        let bars = 4.0 * std::f64::consts::PI * 1.0e-4;
        let [t, n] = s.axial_limits();
        close(n, -(0.09 * 16.0e6 + bars * (400.0e6 - 16.0e6)), 1e-9);
        close(t, bars * 400.0e6, 1e-9);
        let r = s
            .capacity(Forces {
                n: n / 2.0,
                my: 0.0,
                mz: 0.0,
            })
            .unwrap();
        close(r.utilisation, 0.5, 1e-9);
        let over = s
            .capacity(Forces {
                n: 1.1 * n,
                my: 1.0,
                mz: 0.0,
            })
            .unwrap();
        close(over.utilisation, 1.1, 1e-9);
    }

    /// Integração independente por fibras de 0,5 mm do mesmo plano de
    /// deformações, em flexão oblíqua, seção em L com furo.
    #[test]
    fn oblique_bending_matches_an_independent_fibre_sum() {
        let (concrete, steel) = (concrete(), steel());
        let g = SectionGeometry {
            outline_m: vec![
                [0.0, 0.0],
                [0.5, 0.0],
                [0.5, 0.2],
                [0.2, 0.2],
                [0.2, 0.6],
                [0.0, 0.6],
            ],
            openings_m: vec![vec![[0.3, 0.08], [0.38, 0.08], [0.38, 0.14], [0.3, 0.14]]],
            bars: vec![
                bar(0.04, 0.04, 0.016),
                bar(0.46, 0.04, 0.016),
                bar(0.46, 0.16, 0.016),
                bar(0.16, 0.56, 0.02),
                bar(0.04, 0.56, 0.02),
            ],
            deduct_bar_area: false,
        };
        let s = Section::new(g.clone(), &concrete, &steel).unwrap();
        for (n, my, mz) in [
            (-400.0e3, 80.0e3, 50.0e3),
            (-900.0e3, -60.0e3, 40.0e3),
            (50.0e3, 30.0e3, -45.0e3),
            (0.0, -10.0e3, -90.0e3),
        ] {
            let r = s.capacity(Forces { n, my, mz }).unwrap();
            let k = 1.0 / r.utilisation;
            close(r.resistance.my, k * my, 1e-6);
            close(r.resistance.mz, k * mz, 1e-6);
            let h = 5.0e-4;
            let (mut fn_, mut fy, mut fz) = (0.0, 0.0, 0.0);
            for i in 0..1000 {
                for j in 0..1200 {
                    let (y, z) = ((i as f64 + 0.5) * h, (j as f64 + 0.5) * h);
                    let solid =
                        (z < 0.2 || y < 0.2) && !(y > 0.3 && y < 0.38 && z > 0.08 && z < 0.14);
                    let (y, z) = (y - s.centroid_m[0], z - s.centroid_m[1]);
                    let e = -r.strain.at(y, z);
                    if solid && e > 0.0 {
                        let q = if e > 0.002 {
                            16.0e6
                        } else {
                            16.0e6 * (e / 0.002) * (2.0 - e / 0.002)
                        };
                        let f = -q * h * h;
                        fn_ += f;
                        fy += f * z;
                        fz -= f * y;
                    }
                }
            }
            for b in &g.bars {
                let (y, z) = (b.y_m - s.centroid_m[0], b.z_m - s.centroid_m[1]);
                let f = (200.0e9 * r.strain.at(y, z)).clamp(-400.0e6, 400.0e6) * b.area();
                fn_ += f;
                fy += f * z;
                fz -= f * y;
            }
            assert!((fn_ - n).abs() < 2.0e3, "{fn_} {n}");
            assert!((fy - r.resistance.my).abs() < 1.0e3 && (fz - r.resistance.mz).abs() < 1.0e3);
        }
    }

    /// Girar a seção e o momento juntos não muda o aproveitamento.
    #[test]
    fn rotation_does_not_change_the_utilisation() {
        let (concrete, steel) = (concrete(), steel());
        let base = SectionGeometry {
            outline_m: rectangle(0.2, 0.5),
            bars: vec![
                bar(0.05, 0.05, 0.02),
                bar(0.15, 0.05, 0.02),
                bar(0.05, 0.45, 0.012),
            ],
            ..beam()
        };
        let demand = Forces {
            n: -300.0e3,
            my: -90.0e3,
            mz: 20.0e3,
        };
        let reference = Section::new(base.clone(), &concrete, &steel)
            .unwrap()
            .capacity(demand)
            .unwrap()
            .utilisation;
        for degrees in [17.0_f64, 90.0, 133.0, 270.0] {
            let (s, k) = degrees.to_radians().sin_cos();
            let turn = |y: f64, z: f64| [k * y - s * z, s * y + k * z];
            let g = SectionGeometry {
                outline_m: base.outline_m.iter().map(|v| turn(v[0], v[1])).collect(),
                bars: base
                    .bars
                    .iter()
                    .map(|b| {
                        let p = turn(b.y_m, b.z_m);
                        bar(p[0], p[1], b.diameter_m)
                    })
                    .collect(),
                ..base.clone()
            };
            let d = Forces {
                n: demand.n,
                my: k * demand.my - s * demand.mz,
                mz: s * demand.my + k * demand.mz,
            };
            close(
                Section::new(g, &concrete, &steel)
                    .unwrap()
                    .capacity(d)
                    .unwrap()
                    .utilisation,
                reference,
                1e-7,
            );
        }
    }

    /// Mover ou retirar uma barra muda a capacidade; quase sem força normal
    /// e junto das fronteiras dos domínios a solução continua.
    #[test]
    fn bars_and_domain_boundaries() {
        let (concrete, steel) = (concrete(), steel());
        let run = |g: SectionGeometry, n: f64| {
            Section::new(g, &concrete, &steel)
                .unwrap()
                .capacity(Forces {
                    n,
                    my: -50.0e3,
                    mz: 0.0,
                })
                .unwrap()
        };
        let reference = run(beam(), 0.0).utilisation;
        let mut moved = beam();
        moved.bars[0].z_m = 0.10;
        assert!(run(moved, 0.0).utilisation > reference * 1.01);
        let mut fewer = beam();
        fewer.bars.pop();
        assert!(run(fewer, 0.0).utilisation > reference * 1.5);
        close(run(beam(), 1.0).utilisation, reference, 1e-4);
        close(run(beam(), -1.0).utilisation, reference, 1e-4);
        let s = Section::new(column(0.3), &concrete, &steel).unwrap();
        let [t, n] = s.axial_limits();
        let mut modes = Vec::new();
        let mut last = 0.0;
        for i in 1..200 {
            let at = t + (n - t) * f64::from(i) / 200.0;
            let r = s
                .capacity(Forces {
                    n: at,
                    my: 1.0e3,
                    mz: 0.0,
                })
                .unwrap();
            // Diagrama contínuo: passos pequenos, saltos pequenos.
            assert!(
                (r.resistance.my - last).abs() < 6.0e3,
                "{at} {} {last}",
                r.resistance.my
            );
            last = r.resistance.my;
            if modes.last() != Some(&r.mode) {
                modes.push(r.mode);
            }
        }
        assert_eq!(
            modes,
            [
                FailureMode::SteelStrain,
                FailureMode::ConcreteStrain,
                FailureMode::FullCompression
            ]
        );
    }

    /// Inércia fissurada de seção retangular: b·x²/2 = n·As·(d − x).
    #[test]
    fn cracked_inertia_matches_the_closed_form() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(beam(), &concrete, &steel).unwrap();
        let i = s.service_inertias(true, false).unwrap();
        let na = 8.0 * 2.0 * std::f64::consts::PI * 1.0e-4;
        let x = (-na + (na * na + 2.0 * 0.2 * na * 0.45).sqrt()) / 0.2;
        close(i.cracked_axis_m, x, 1e-9);
        close(
            i.cracked_m4,
            0.2 * x.powi(3) / 3.0 + na * (0.45 - x).powi(2),
            1e-9,
        );
        close(i.gross_m4, 0.2 * 0.125 / 12.0, 1e-9);
        close(i.cracking_moment_nm, 3.0e6 * 0.2 * 0.25 / 6.0, 1e-9);
        assert_eq!(i.effective(i.cracking_moment_nm, 3.0), i.gross_m4);
        close(
            i.effective(2.0 * i.cracking_moment_nm, 3.0),
            0.125 * i.gross_m4 + 0.875 * i.cracked_m4,
            1e-12,
        );
    }

    #[test]
    fn domain_durability_and_geometry_are_checked() {
        let (mut m, steel) = (concrete(), steel());
        for (fck, ok) in [
            (20.0e6, true),
            (50.0e6, true),
            (19.99e6, false),
            (50.01e6, false),
        ] {
            m.fck_pa = fck;
            assert_eq!(m.error().is_none(), ok);
        }
        assert_eq!(m.error().unwrap().code, "concrete_out_of_domain");
        m = concrete();
        let s = m.strengths();
        assert_eq!(
            (s.characteristic_pa, s.mean_pa, s.design_pa, s.diagram_pa),
            (30.0e6, 38.0e6, 20.0e6, 16.0e6)
        );
        let mut d = Durability {
            environment_class: "II fictícia".into(),
            class_origin: origin(),
            design_life_years: 50.0,
            nominal_cover_m: c(0.03),
            minimum_fck_pa: c(25.0e6),
            maximum_water_cement: c(0.6),
            specified_water_cement: 0.6,
        };
        assert!(d.error(&m).is_none());
        d.specified_water_cement = 0.61;
        assert_eq!(d.error(&m).unwrap().code, "durability_water_cement");
        d.minimum_fck_pa = c(35.0e6);
        assert_eq!(d.error(&m).unwrap().code, "durability_strength");
        close(
            Section::new(beam(), &m, &steel).unwrap().cover(0.005),
            0.035,
            1e-9,
        );
        let bad = |f: &dyn Fn(&mut SectionGeometry)| {
            let mut g = beam();
            f(&mut g);
            Section::new(g, &m, &steel).err().unwrap().code
        };
        for f in [
            &(|g: &mut SectionGeometry| g.bars[0].y_m = 0.005) as &dyn Fn(&mut SectionGeometry),
            &|g| g.bars[0].y_m = 0.14,
            &|g| g.bars.clear(),
            &|g| g.outline_m.swap(1, 2),
            &|g| g.openings_m.push(vec![[0.1, 0.1], [0.3, 0.1], [0.1, 0.2]]),
        ] {
            assert_eq!(bad(f), "concrete_section_invalid");
        }
    }
}
