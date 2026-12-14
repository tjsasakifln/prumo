//! Basic grillage generator for a rectangular isotropic slab (PRU-022).
//!
//! Each grillage bar represents a slab strip of width b (half width on the
//! edges). Equivalent properties per strip, isotropic thin plate (Kirchhoff):
//!
//! * bending: E·I = D·b with D = E t³ / (12 (1 − ν²)), so I = b t³ / (12 (1 − ν²));
//! * torsion: G·J = D · b, so J = b t³ / (6 (1 − ν)). With this choice the
//!   continuum equation of the grillage, D w,xxxx + (G Jx/b + G Jy/b) w,xxyy +
//!   D w,yyyy = q, coincides with the plate equation D ∇⁴w = q (twisting term 2D).
//!   The alternative G·J = D (1 − ν) b (J = b t³/6, Hambly, *Bridge Deck
//!   Behaviour*, 1991, ch. 5) omits the Poisson part 2νD of the twisting term and
//!   was measured 12 % too flexible against the Navier series for ν = 0,2
//!   (docs/evidencias/PRU-022.md). Consequence: bar torques equal D·w,xy·b, i.e.
//!   1/(1 − ν) times the plate twisting moment D(1 − ν)w,xy; multiply by (1 − ν)
//!   to recover the plate twisting moment;
//! * axial and in-plane bending: A = b t, I_in-plane = t b³ / 12;
//! * shear areas κ·b·t with κ = 5/6 (only used with Timoshenko).
//!
//! Masses are lumped at the nodes by tributary area (ρ t A_trib). The grillage
//! is an approximation of the plate: it does not represent Poisson coupling
//! between directions nor the twisting-moment distribution exactly; results
//! must be compared with a plate model or a reference before use.
use crate::contract::*;
use serde::{Deserialize, Serialize};

pub const SHEAR_FACTOR: f64 = 5.0 / 6.0;
pub const MIN_SPAN_TO_THICKNESS: f64 = 10.0;
pub const MAX_DIVISIONS: u32 = 200;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeSupport {
    /// No support generated (the caller adds supports or connections).
    None,
    /// Vertical restraint on the four edges.
    SimplySupportedAll,
    /// Vertical restraint on the edges x = 0 and x = Lx (one-way slab).
    SimplySupportedXEdges,
    /// All six degrees restrained on the four edges.
    ClampedAll,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GrillageSpec {
    pub id_prefix: String,
    /// Slab corner; the slab lies in the plane Z = origin z.
    pub origin_m: [f64; 3],
    pub span_x_m: f64,
    pub span_y_m: f64,
    pub divisions_x: u32,
    pub divisions_y: u32,
    pub thickness_m: f64,
    pub elastic_modulus_pa: f64,
    pub poisson_ratio: f64,
    pub density_kg_per_m3: f64,
    pub formulation: Formulation,
    pub edge_support: EdgeSupport,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeMass {
    pub node: String,
    pub mass_kg: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grillage {
    pub nodes: Vec<Node>,
    pub members: Vec<Member>,
    pub supports: Vec<Support>,
    pub masses: Vec<NodeMass>,
    /// Plate flexural rigidity D (N·m).
    pub plate_rigidity_nm: f64,
    pub basis: String,
}

impl GrillageSpec {
    pub fn node_id(&self, i: u32, j: u32) -> String {
        format!("{}-n{i}-{j}", self.id_prefix)
    }
    fn dx(&self) -> f64 {
        self.span_x_m / self.divisions_x as f64
    }
    fn dy(&self) -> f64 {
        self.span_y_m / self.divisions_y as f64
    }
    /// Tributary width of node index k among `n` divisions of size `d`.
    fn tributary(k: u32, n: u32, d: f64) -> f64 {
        if k == 0 || k == n { d / 2.0 } else { d }
    }
    /// Nodal loads for a uniform pressure q (N/m², positive along −Z, i.e. gravity).
    pub fn uniform_pressure(&self, pressure_pa: f64) -> Vec<Load> {
        let mut loads = Vec::new();
        for i in 0..=self.divisions_x {
            for j in 0..=self.divisions_y {
                let area = Self::tributary(i, self.divisions_x, self.dx())
                    * Self::tributary(j, self.divisions_y, self.dy());
                loads.push(Load::Nodal {
                    node: self.node_id(i, j),
                    force_n: [0.0, 0.0, -pressure_pa * area],
                    moment_nm: [0.0; 3],
                });
            }
        }
        loads
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GrillageError(pub String);

pub fn generate(spec: &GrillageSpec) -> Result<Grillage, GrillageError> {
    let e = spec.elastic_modulus_pa;
    let nu = spec.poisson_ratio;
    let t = spec.thickness_m;
    if spec.id_prefix.trim().is_empty()
        || spec.id_prefix.chars().count() > 64
        || !spec.origin_m.iter().all(|v| v.is_finite())
        || ![spec.span_x_m, spec.span_y_m, t, e, spec.density_kg_per_m3]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
        || !(nu.is_finite() && (0.0..0.5).contains(&nu))
        || !(1..=MAX_DIVISIONS).contains(&spec.divisions_x)
        || !(1..=MAX_DIVISIONS).contains(&spec.divisions_y)
    {
        return Err(GrillageError(format!(
            "Grelha: prefixo, vãos, espessura, E e densidade devem ser positivos e finitos; 0 ≤ ν < 0,5; divisões entre 1 e {MAX_DIVISIONS}."
        )));
    }
    if spec.span_x_m.min(spec.span_y_m) / t < MIN_SPAN_TO_THICKNESS {
        return Err(GrillageError(format!(
            "Grelha: vão/espessura = {:.2} abaixo de {MIN_SPAN_TO_THICKNESS}; a equivalência de placa delgada não se aplica.",
            spec.span_x_m.min(spec.span_y_m) / t
        )));
    }
    let g = e / (2.0 * (1.0 + nu));
    let d = e * t.powi(3) / (12.0 * (1.0 - nu * nu));
    let (dx, dy) = (spec.dx(), spec.dy());
    let [x0, y0, z0] = spec.origin_m;
    let mut nodes = Vec::new();
    let mut masses = Vec::new();
    for i in 0..=spec.divisions_x {
        for j in 0..=spec.divisions_y {
            let id = spec.node_id(i, j);
            nodes.push(Node {
                id: id.clone(),
                position_m: [x0 + dx * i as f64, y0 + dy * j as f64, z0],
            });
            masses.push(NodeMass {
                node: id,
                mass_kg: spec.density_kg_per_m3
                    * t
                    * GrillageSpec::tributary(i, spec.divisions_x, dx)
                    * GrillageSpec::tributary(j, spec.divisions_y, dy),
            });
        }
    }
    let justification = "Barra de grelha equivalente a faixa de placa delgada (Kirchhoff); o domínio é conferido pela razão vão/espessura da laje.".to_string();
    let strip = |width: f64| SectionProperties {
        area_m2: width * t,
        iy_m4: t * width.powi(3) / 12.0,
        iz_m4: width * t.powi(3) / (12.0 * (1.0 - nu * nu)),
        torsion_j_m4: width * t.powi(3) / (6.0 * (1.0 - nu)),
        shear_area_y_m2: Some(SHEAR_FACTOR * width * t),
        shear_area_z_m2: Some(SHEAR_FACTOR * width * t),
        depth_y_m: Some(t),
        depth_z_m: Some(width),
    };
    let member = |id: String, a: String, b: String, width: f64| Member {
        id,
        start_node: a,
        end_node: b,
        local_y: [0.0, 0.0, 1.0],
        behavior: MemberBehavior::Frame,
        formulation: spec.formulation,
        formulation_justification: Some(justification.clone()),
        torsion: TorsionModel::SaintVenant,
        material: MaterialProperties {
            elastic_modulus_pa: e,
            shear_modulus_pa: g,
            thermal_expansion_per_k: None,
        },
        section: SectionDefinition::Constant {
            properties: strip(width),
        },
        releases: [[EndCondition::Continuous; 6]; 2],
        offsets_m: [[0.0; 3]; 2],
    };
    let mut members = Vec::new();
    for j in 0..=spec.divisions_y {
        let width = GrillageSpec::tributary(j, spec.divisions_y, dy);
        for i in 0..spec.divisions_x {
            members.push(member(
                format!("{}-x{i}-{j}", spec.id_prefix),
                spec.node_id(i, j),
                spec.node_id(i + 1, j),
                width,
            ));
        }
    }
    for i in 0..=spec.divisions_x {
        let width = GrillageSpec::tributary(i, spec.divisions_x, dx);
        for j in 0..spec.divisions_y {
            members.push(member(
                format!("{}-y{i}-{j}", spec.id_prefix),
                spec.node_id(i, j),
                spec.node_id(i, j + 1),
                width,
            ));
        }
    }
    let mut supports = Vec::new();
    let fixed = SupportCondition::Fixed;
    let free = SupportCondition::Free;
    let (nx, ny) = (spec.divisions_x, spec.divisions_y);
    for i in 0..=nx {
        for j in 0..=ny {
            let on_x_edge = i == 0 || i == nx;
            let on_y_edge = j == 0 || j == ny;
            let mut conditions = [free; 6];
            let supported = match spec.edge_support {
                EdgeSupport::None => false,
                EdgeSupport::SimplySupportedAll | EdgeSupport::ClampedAll => on_x_edge || on_y_edge,
                EdgeSupport::SimplySupportedXEdges => on_x_edge,
            };
            if !supported {
                continue;
            }
            if spec.edge_support == EdgeSupport::ClampedAll {
                conditions = [fixed; 6];
            } else {
                conditions[2] = fixed;
                // In-plane rigid motions: (0,0) holds ux, uy; (nx,0) holds uy.
                if i == 0 && j == 0 {
                    conditions[0] = fixed;
                    conditions[1] = fixed;
                }
                if i == nx && j == 0 {
                    conditions[1] = fixed;
                }
            }
            supports.push(Support {
                node: spec.node_id(i, j),
                axes: None,
                conditions,
            });
        }
    }
    Ok(Grillage {
        nodes,
        members,
        supports,
        masses,
        plate_rigidity_nm: d,
        basis: "Faixa de largura b: E·I = D·b, D = E t³/(12(1−ν²)); G·J = D·b (J = b t³/(6(1−ν))), equação contínua da grelha igual à da placa; torque da barra = (1/(1−ν)) × momento volvente da placa; A = b t; massa nodal ρ t A_trib.".into(),
    })
}
