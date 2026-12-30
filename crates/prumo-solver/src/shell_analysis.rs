//! Shell validation, mesh quality, element construction, recovery of stress
//! resultants, singular zones and region summaries (PRU-023).
use crate::contract::*;
use crate::shell::{
    self, GeometryError, ShellElement, ShellGeometry, ShellMaterial, TransverseShear, Vector24,
};
use nalgebra::Vector3;
use std::collections::{BTreeMap, BTreeSet};

pub const RECOVERY_METHOD: &str = "Média nodal ponderada pela área dos valores de Gauss 2×2 extrapolados aos vértices, girados para o referencial nodal da região; indicador de recuperação por diferença entre valor suavizado e valor do elemento";
/// Thickness over √(region area) above which plate theory is not accepted.
pub const MAX_THICKNESS_TO_SPAN: f64 = 0.5;
/// Thickness over √(region area) above which a warning is issued.
pub const THICK_WARNING: f64 = 0.2;
/// Corner jacobian ratio below which the element is reported as distorted.
pub const DISTORTED_JACOBIAN_RATIO: f64 = 0.2;
/// Region slenderness √A / t from which a dominant shear energy means locking.
pub const LOCKING_SLENDERNESS: f64 = 20.0;
/// Fraction of transverse shear energy in (bending + shear) that signals locking.
pub const LOCKING_SHEAR_FRACTION: f64 = 0.25;
/// Singular radius factor applied to the largest adjacent edge when no radius is given.
pub const SINGULAR_RADIUS_FACTOR: f64 = 1.5;
/// Largest angle between the declared normal and the normal of the element
/// geometry (degrees). Above it the declared orientation is refused.
pub const MAX_NORMAL_DEVIATION_DEG: f64 = 30.0;
/// Drilling (in-plane rotation penalty) energy above this fraction of the
/// region strain energy: the result depends on the declared penalty.
pub const DRILLING_ENERGY_FRACTION: f64 = 0.01;
const REENTRANT_TOLERANCE_DEG: f64 = 1.0;

fn diag(severity: Severity, code: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity,
        code: code.into(),
        message,
        node: None,
        member: None,
        dof: None,
        mode: Vec::new(),
        constraint: None,
    }
}

fn shell_diag(severity: Severity, code: &str, shell: &str, message: String) -> Diagnostic {
    Diagnostic {
        member: Some(shell.into()),
        ..diag(severity, code, message)
    }
}

fn finite3(v: &[f64; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}

pub fn transverse_shear(f: ShellFormulation) -> TransverseShear {
    match f {
        ShellFormulation::Mitc4 => TransverseShear::Mitc4,
        ShellFormulation::FullIntegrationLockingStudy => TransverseShear::FullIntegration,
    }
}

/// Geometry of a declared shell, if its nodes exist.
pub fn shell_geometry(
    shell: &Shell,
    nodes: &BTreeMap<&str, [f64; 3]>,
) -> Option<Result<ShellGeometry, GeometryError>> {
    let mut points = [Vector3::zeros(); 4];
    for (k, id) in shell.nodes.iter().enumerate() {
        points[k] = Vector3::from(*nodes.get(id.as_str())?);
    }
    Some(shell::geometry(
        &points,
        &Vector3::from(shell.normal),
        &Vector3::from(shell.local_x),
    ))
}

struct RegionStats {
    area: f64,
    thickness_area: f64,
}

/// Validates the shells and returns the mesh quality report.
pub fn validate_shells(
    input: &AnalysisInput,
    nodes: &BTreeMap<&str, [f64; 3]>,
    member_ids: &BTreeSet<&str>,
    out: &mut Vec<Diagnostic>,
) -> Option<ShellMeshReport> {
    if input.shells.is_empty() {
        return None;
    }
    let s = &input.settings;
    if !(s.shell_drilling_factor.is_finite() && (1.0e-8..=1.0).contains(&s.shell_drilling_factor))
        || s.shell_singular_radius_m
            .is_some_and(|r| !(r.is_finite() && r > 0.0))
        || !(s.shell_max_warp_ratio.is_finite() && s.shell_max_warp_ratio > 0.0)
        || !(s.shell_max_aspect_ratio.is_finite() && s.shell_max_aspect_ratio >= 1.0)
    {
        out.push(diag(Severity::Error, "invalid_shell_settings", "Fator de giro no plano entre 1e-8 e 1, raio singular positivo, empenamento máximo positivo e razão de aspecto máxima ≥ 1.".into()));
    }
    let mut report = ShellMeshReport {
        elements: input.shells.len(),
        min_jacobian_ratio: f64::MAX,
        min_angle_deg: f64::MAX,
        min_thickness_m: f64::MAX,
        drilling_factor: s.shell_drilling_factor,
        formulation: "MITC4 (membrana bilinear, flexão Reissner-Mindlin com cisalhamento covariante assumido, giro no plano por penalidade de Hughes-Brezzi)".into(),
        ..ShellMeshReport::default()
    };
    let mut ids = BTreeSet::new();
    let mut regions: BTreeMap<&str, RegionStats> = BTreeMap::new();
    let mut directed: BTreeMap<(&str, &str, &str), Vec<&str>> = BTreeMap::new();
    // (região, nó, nó) -> [(casca, espessura)]
    type EdgeUsers<'a> = BTreeMap<(&'a str, &'a str, &'a str), Vec<(&'a str, f64)>>;
    let mut undirected: EdgeUsers = BTreeMap::new();
    let mut full_integration = Vec::new();
    for shell in &input.shells {
        let id = shell.id.as_str();
        if id.trim().is_empty()
            || id.chars().count() > MAX_ID_CHARACTERS
            || shell.region.trim().is_empty()
            || shell.region.chars().count() > MAX_ID_CHARACTERS
        {
            out.push(diag(Severity::Error, "invalid_identifier", format!("Casca com identificador ou região vazios ou acima de {MAX_ID_CHARACTERS} caracteres.")));
        }
        if !ids.insert(id) || member_ids.contains(id) {
            out.push(shell_diag(
                Severity::Error,
                "duplicate_shell",
                id,
                format!(
                    "Elemento de casca '{id}' repetido ou com o mesmo identificador de uma barra."
                ),
            ));
        }
        let distinct: BTreeSet<&str> = shell.nodes.iter().map(String::as_str).collect();
        if distinct.len() != 4 {
            out.push(shell_diag(
                Severity::Error,
                "shell_repeated_node",
                id,
                format!("Casca '{id}': os quatro nós devem ser distintos."),
            ));
            continue;
        }
        if let Some(missing) = shell.nodes.iter().find(|n| !nodes.contains_key(n.as_str())) {
            out.push(shell_diag(
                Severity::Error,
                "unknown_node",
                id,
                format!("Casca '{id}' referencia o nó inexistente '{missing}'."),
            ));
            continue;
        }
        let t = shell.thickness_m;
        if !(t.is_finite() && t > 0.0) {
            out.push(shell_diag(
                Severity::Error,
                "invalid_shell_thickness",
                id,
                format!("Casca '{id}': espessura deve ser positiva e finita (m)."),
            ));
        }
        let m = &shell.material;
        if !(m.elastic_modulus_pa.is_finite()
            && m.elastic_modulus_pa > 0.0
            && m.poisson_ratio.is_finite()
            && (0.0..0.5).contains(&m.poisson_ratio))
        {
            out.push(shell_diag(
                Severity::Error,
                "invalid_material",
                id,
                format!("Casca '{id}': E positivo e finito (Pa) e 0 ≤ ν < 0,5."),
            ));
        }
        if !finite3(&shell.normal)
            || (Vector3::from(shell.normal).norm() - 1.0).abs() > 1.0e-6
            || !finite3(&shell.local_x)
        {
            out.push(shell_diag(
                Severity::Error,
                "invalid_shell_axes",
                id,
                format!("Casca '{id}': normal declarada unitária e direção de referência finita."),
            ));
            continue;
        }
        if shell.formulation == ShellFormulation::FullIntegrationLockingStudy {
            full_integration.push(id);
        }
        let geometry = match shell_geometry(shell, nodes) {
            Some(Ok(g)) => g,
            Some(Err(GeometryError::Inverted)) => {
                out.push(shell_diag(Severity::Error, "shell_inverted", id, format!("Casca '{id}': a numeração dos nós gira no sentido contrário ao da normal declarada (elemento invertido). Nenhuma correção automática foi feita.")));
                continue;
            }
            Some(Err(GeometryError::ReferenceParallel)) => {
                out.push(shell_diag(
                    Severity::Error,
                    "invalid_shell_axes",
                    id,
                    format!("Casca '{id}': direção de referência do eixo x paralela à normal."),
                ));
                continue;
            }
            _ => {
                out.push(shell_diag(
                    Severity::Error,
                    "shell_degenerate",
                    id,
                    format!("Casca '{id}': elemento degenerado (área nula ou nós alinhados)."),
                ));
                continue;
            }
        };
        let actual = geometry.rotation.row(2).transpose();
        let deviation = actual
            .dot(&Vector3::from(shell.normal))
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        if deviation > MAX_NORMAL_DEVIATION_DEG {
            out.push(shell_diag(Severity::Error, "shell_normal_mismatch", id, format!("Casca '{id}': a normal declarada difere {deviation:.1}° da normal da geometria (limite {MAX_NORMAL_DEVIATION_DEG}°). Declare a normal coerente com os nós; nada foi corrigido automaticamente.")));
            continue;
        }
        let q = shell::quality(&geometry);
        report.min_jacobian_ratio = report.min_jacobian_ratio.min(q.jacobian_ratio);
        report.max_aspect_ratio = report.max_aspect_ratio.max(q.aspect_ratio);
        report.min_angle_deg = report.min_angle_deg.min(q.min_angle_deg);
        report.max_angle_deg = report.max_angle_deg.max(q.max_angle_deg);
        report.max_warp_ratio = report.max_warp_ratio.max(q.warp_ratio);
        if t.is_finite() && t > 0.0 {
            report.min_thickness_m = report.min_thickness_m.min(t);
            report.max_thickness_m = report.max_thickness_m.max(t);
        }
        if q.jacobian_ratio <= 0.0 || q.max_angle_deg >= 180.0 {
            out.push(shell_diag(Severity::Error, "shell_invalid_jacobian", id, format!("Casca '{id}': jacobiano não positivo num vértice (quadrilátero côncavo ou cruzado; maior ângulo {:.1}°).", q.max_angle_deg)));
        } else if q.jacobian_ratio < DISTORTED_JACOBIAN_RATIO {
            out.push(shell_diag(Severity::Warning, "shell_distorted", id, format!("Casca '{id}': razão de jacobianos {:.3} abaixo de {DISTORTED_JACOBIAN_RATIO}; elemento muito distorcido.", q.jacobian_ratio)));
        }
        if q.warp_ratio > s.shell_max_warp_ratio {
            out.push(shell_diag(Severity::Error, "shell_warped", id, format!("Casca '{id}': empenamento |w|/√A = {:.4} acima de {:.4}; o elemento plano não representa essa geometria.", q.warp_ratio, s.shell_max_warp_ratio)));
        }
        if q.aspect_ratio > s.shell_max_aspect_ratio {
            out.push(shell_diag(
                Severity::Error,
                "shell_aspect_ratio",
                id,
                format!(
                    "Casca '{id}': razão de aspecto {:.2} acima de {:.1}.",
                    q.aspect_ratio, s.shell_max_aspect_ratio
                ),
            ));
        } else if q.aspect_ratio > 0.5 * s.shell_max_aspect_ratio {
            out.push(shell_diag(
                Severity::Warning,
                "shell_high_aspect_ratio",
                id,
                format!("Casca '{id}': razão de aspecto {:.2}.", q.aspect_ratio),
            ));
        }
        if q.min_angle_deg < 15.0 || (q.max_angle_deg > 165.0 && q.max_angle_deg < 180.0) {
            out.push(shell_diag(
                Severity::Warning,
                "shell_angle",
                id,
                format!(
                    "Casca '{id}': ângulos internos entre {:.1}° e {:.1}°, fora de 15° a 165°.",
                    q.min_angle_deg, q.max_angle_deg
                ),
            ));
        }
        let stats = regions.entry(shell.region.as_str()).or_insert(RegionStats {
            area: 0.0,
            thickness_area: 0.0,
        });
        stats.area += geometry.area;
        stats.thickness_area += geometry.area * t;
        let region = shell.region.as_str();
        for k in 0..4 {
            let a = shell.nodes[k].as_str();
            let b = shell.nodes[(k + 1) % 4].as_str();
            directed.entry((region, a, b)).or_default().push(id);
            let key = if a < b {
                (region, a, b)
            } else {
                (region, b, a)
            };
            undirected.entry(key).or_default().push((id, t));
        }
    }
    for ((region, a, b), owners) in &directed {
        if owners.len() > 1 {
            out.push(shell_diag(Severity::Error, "shell_orientation_inconsistent", owners[0], format!("Região '{region}': os elementos {} percorrem a aresta {a}–{b} no mesmo sentido; as normais vizinhas são opostas.", owners.join(", "))));
        }
    }
    for ((region, a, b), owners) in &undirected {
        if owners.len() > 2 {
            out.push(shell_diag(
                Severity::Error,
                "shell_nonmanifold_edge",
                owners[0].0,
                format!(
                    "Região '{region}': a aresta {a}–{b} é compartilhada por {} elementos.",
                    owners.len()
                ),
            ));
        } else if owners.len() == 2 {
            let (t0, t1) = (owners[0].1, owners[1].1);
            if t0 > 0.0 && t1 > 0.0 && t0.max(t1) / t0.min(t1) > 2.0 {
                out.push(shell_diag(Severity::Warning, "shell_thickness_jump", owners[0].0, format!("Região '{region}': espessura muda de {t0} m para {t1} m entre elementos vizinhos (razão acima de 2).")));
            }
        }
    }
    report.regions = regions.len();
    for (region, stats) in &regions {
        if stats.area <= 0.0 {
            continue;
        }
        let mean_t = stats.thickness_area / stats.area;
        let ratio = mean_t / stats.area.sqrt();
        report.max_thickness_to_span = report.max_thickness_to_span.max(ratio);
        if ratio > MAX_THICKNESS_TO_SPAN {
            out.push(diag(Severity::Error, "shell_thickness_outside_domain", format!("Região '{region}': t/√A = {ratio:.3} acima de {MAX_THICKNESS_TO_SPAN}; a teoria de placas e cascas não se aplica (exige modelo sólido).")));
        } else if ratio > THICK_WARNING {
            out.push(diag(Severity::Warning, "thick_shell", format!("Região '{region}': t/√A = {ratio:.3}; placa espessa, deformação por cisalhamento relevante (incluída na formulação).")));
        }
    }
    if !full_integration.is_empty() {
        report.formulation =
            "Integração completa do cisalhamento transversal (estudo de travamento)".into();
        out.push(diag(Severity::Warning, "full_integration_locking_study", format!("{} elemento(s) com integração completa do cisalhamento: formulação sujeita a travamento em placas finas, aceita apenas para estudo comparativo.", full_integration.len())));
    }
    drilling_connections(input, nodes, out);
    if report.min_thickness_m == f64::MAX {
        report.min_thickness_m = 0.0;
    }
    if report.min_jacobian_ratio == f64::MAX {
        report.min_jacobian_ratio = 0.0;
    }
    if report.min_angle_deg == f64::MAX {
        report.min_angle_deg = 0.0;
    }
    Some(report)
}

/// Bars ending at a shell node and nodal moments about a shell normal are
/// carried by the in-plane rotation penalty (drilling), whose value is a
/// declared hypothesis, not a physical stiffness. Reported, never hidden.
fn drilling_connections(
    input: &AnalysisInput,
    nodes: &BTreeMap<&str, [f64; 3]>,
    out: &mut Vec<Diagnostic>,
) {
    let mut normals: BTreeMap<&str, Vec<Vector3<f64>>> = BTreeMap::new();
    for shell in &input.shells {
        if let Some(Ok(g)) = shell_geometry(shell, nodes) {
            for n in &shell.nodes {
                normals
                    .entry(n.as_str())
                    .or_default()
                    .push(g.rotation.row(2).transpose());
            }
        }
    }
    for member in &input.members {
        for end in [&member.start_node, &member.end_node] {
            if normals.contains_key(end.as_str()) {
                out.push(Diagnostic {
                    member: Some(member.id.clone()),
                    node: Some(end.clone()),
                    ..diag(Severity::Warning, "drilling_dependent_connection", format!("Barra '{}' ligada à casca só pelo nó '{end}': a rotação em torno da normal da casca (torção do pilar, flexão no plano da laje) é transmitida pela penalidade de giro no plano, hipótese declarada. Confira a sensibilidade a `shell_drilling_factor` antes de usar esses esforços.", member.id))
                });
            }
        }
    }
    for case in &input.load_cases {
        for load in &case.loads {
            if let Load::Nodal {
                node, moment_nm, ..
            } = load
                && let Some(list) = normals.get(node.as_str())
            {
                let m = Vector3::from(*moment_nm);
                if m.norm() > 0.0 && list.iter().any(|n| n.dot(&m).abs() > 1.0e-6 * m.norm()) {
                    out.push(Diagnostic {
                        node: Some(node.clone()),
                        ..diag(Severity::Warning, "drilling_moment_load", format!("Caso '{}': momento no nó de casca '{node}' com componente em torno da normal; é resistido pela penalidade de giro no plano e o resultado local depende de `shell_drilling_factor`.", case.id))
                    });
                }
            }
        }
    }
}

pub fn validate_traction(
    case: &str,
    shell: &str,
    traction: &[f64; 3],
    shells: &BTreeSet<&str>,
    out: &mut Vec<Diagnostic>,
) {
    if !shells.contains(shell) {
        out.push(shell_diag(
            Severity::Error,
            "unknown_shell",
            shell,
            format!("Caso '{case}': tração em casca inexistente '{shell}'."),
        ));
    }
    if !finite3(traction) {
        out.push(shell_diag(
            Severity::Error,
            "invalid_load",
            shell,
            format!("Caso '{case}': tração de superfície não finita."),
        ));
    }
}

/// Builds the elements (validation already passed).
pub fn build(
    input: &AnalysisInput,
    node_index: &BTreeMap<&str, usize>,
    positions: &BTreeMap<&str, [f64; 3]>,
) -> Vec<ShellElement> {
    let index: BTreeMap<&str, usize> = input
        .shells
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut tractions = vec![vec![Vector3::zeros(); input.load_cases.len()]; input.shells.len()];
    for (c, case) in input.load_cases.iter().enumerate() {
        for load in &case.loads {
            if let Load::ShellTraction { shell, traction_pa } = load
                && let Some(i) = index.get(shell.as_str())
            {
                tractions[*i][c] += Vector3::from(*traction_pa);
            }
        }
    }
    input
        .shells
        .iter()
        .zip(tractions)
        .filter_map(|(shell, tractions)| {
            let geometry = shell_geometry(shell, positions)?.ok()?;
            Some(ShellElement::new(
                shell.id.clone(),
                shell.region.clone(),
                shell.nodes.clone().map(|n| node_index[n.as_str()]),
                geometry,
                shell.thickness_m,
                ShellMaterial {
                    e: shell.material.elastic_modulus_pa,
                    nu: shell.material.poisson_ratio,
                },
                transverse_shear(shell.formulation),
                input.settings.shell_drilling_factor,
                tractions,
            ))
        })
        .collect()
}

/// Resultant force and moment about `reference` of the shell tractions of a case.
pub fn traction_resultant(
    elements: &[ShellElement],
    case: usize,
    reference: &Vector3<f64>,
) -> (Vector3<f64>, Vector3<f64>, f64, f64) {
    let mut force = Vector3::zeros();
    let mut moment = Vector3::zeros();
    let (mut fs, mut ms) = (0.0, 0.0);
    for e in elements {
        let t = e
            .tractions
            .get(case)
            .copied()
            .unwrap_or_else(Vector3::zeros);
        if t.norm() == 0.0 {
            continue;
        }
        for (p, w) in e.integration_points() {
            let f = t * w;
            let m = (p - reference).cross(&f);
            force += f;
            moment += m;
            fs += f.abs().sum();
            ms += m.abs().sum();
        }
    }
    (force, moment, fs, ms)
}

/// Static information needed to find singular points.
pub struct Context<'a> {
    pub input: &'a AnalysisInput,
    pub labels: &'a [String],
    pub positions: &'a [Vector3<f64>],
    /// Restrained translation directions (fixed or spring), global unit
    /// vectors, per node.
    pub restrained: &'a [Vec<Vector3<f64>>],
    /// Bars (members) attached to each node, by the other end node.
    pub bar_neighbours: &'a [Vec<usize>],
}

fn principal_max_abs(m: &[f64; 3]) -> f64 {
    let c = 0.5 * (m[0] + m[1]);
    let r = (0.25 * (m[0] - m[1]).powi(2) + m[2] * m[2]).sqrt();
    (c + r).abs().max((c - r).abs())
}

fn rotate_tensor(v: &[f64; 3], c: f64, s: f64) -> [f64; 3] {
    [
        c * c * v[0] + s * s * v[1] - 2.0 * c * s * v[2],
        s * s * v[0] + c * c * v[1] + 2.0 * c * s * v[2],
        c * s * (v[0] - v[1]) + (c * c - s * s) * v[2],
    ]
}

fn rotate_vector(v: &[f64; 2], c: f64, s: f64) -> [f64; 2] {
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}

type Corner = ([f64; 3], [f64; 3], [f64; 2]);

/// Results of one load case for all shells.
pub fn recover(
    ctx: &Context,
    elements: &[ShellElement],
    displacements: &[[f64; 6]],
    case: usize,
) -> (
    Vec<ShellResult>,
    Vec<ShellNodeResult>,
    Vec<ShellRegionResult>,
) {
    let input = ctx.input;
    // Element values.
    let mut corner_values: Vec<[Corner; 4]> = Vec::with_capacity(elements.len());
    let mut results = Vec::with_capacity(elements.len());
    let mut energies = Vec::with_capacity(elements.len());
    for e in elements {
        let mut global = Vector24::zeros();
        for (k, node) in e.nodes.iter().enumerate() {
            for d in 0..6 {
                global[6 * k + d] = displacements[*node][d];
            }
        }
        let local = e.local_displacements(&global);
        let mut gauss_n = [[0.0; 3]; 4];
        let mut gauss_m = [[0.0; 3]; 4];
        let mut gauss_q = [[0.0; 2]; 4];
        for (g, (xi, eta)) in shell::GAUSS_2X2.iter().enumerate() {
            let r = e.resultants_at(&local, *xi, *eta);
            gauss_n[g] = r.n;
            gauss_m[g] = r.m;
            gauss_q[g] = r.q;
        }
        let mean = |values: &[[f64; 3]; 4]| {
            let mut out = [0.0; 3];
            for v in values {
                for c in 0..3 {
                    out[c] += v[c] / 4.0;
                }
            }
            out
        };
        let qn = [
            gauss_q.iter().map(|q| q[0]).sum::<f64>() / 4.0,
            gauss_q.iter().map(|q| q[1]).sum::<f64>() / 4.0,
        ];
        let cn = shell::extrapolate_to_corners(&gauss_n);
        let cm = shell::extrapolate_to_corners(&gauss_m);
        let cq = shell::extrapolate_to_corners(&gauss_q);
        corner_values.push(std::array::from_fn(|k| (cn[k], cm[k], cq[k])));
        let energy = e.energy(&local);
        energies.push(energy);
        let r = e.geometry.rotation;
        results.push(ShellResult {
            shell: e.label.clone(),
            region: e.region.clone(),
            centroid_m: e.geometry.center.into(),
            local_x: [r[(0, 0)], r[(0, 1)], r[(0, 2)]],
            local_y: [r[(1, 0)], r[(1, 1)], r[(1, 2)]],
            normal: [r[(2, 0)], r[(2, 1)], r[(2, 2)]],
            membrane_n_per_m: mean(&gauss_n),
            moment_nm_per_m: mean(&gauss_m),
            shear_n_per_m: qn,
            strain_energy_j: energy.total(),
            recovery_indicator: 0.0,
            singular_zone: false,
        });
    }
    // Regions.
    let mut by_region: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, e) in elements.iter().enumerate() {
        by_region.entry(e.region.as_str()).or_default().push(i);
    }
    let mut node_results = Vec::new();
    let mut region_results = Vec::new();
    for (region, members) in &by_region {
        // Topology.
        let mut node_elements: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        let mut edges: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut neighbours: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let mut thickness_area = 0.0;
        let mut area = 0.0;
        for &i in members {
            let e = &elements[i];
            thickness_area += e.thickness * e.geometry.area;
            area += e.geometry.area;
            for k in 0..4 {
                let a = e.nodes[k];
                let b = e.nodes[(k + 1) % 4];
                node_elements.entry(a).or_default().push((i, k));
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
                neighbours.entry(a).or_default().insert(b);
                neighbours.entry(b).or_default().insert(a);
            }
        }
        let boundary: BTreeSet<usize> = edges
            .iter()
            .filter(|(_, count)| **count == 1)
            .flat_map(|((a, b), _)| [*a, *b])
            .collect();
        let region_nodes: BTreeSet<usize> = node_elements.keys().copied().collect();
        // Singular points.
        let mut singular: Vec<(usize, SingularityKind)> = Vec::new();
        for (&node, incident) in &node_elements {
            if boundary.contains(&node) {
                let angle: f64 = incident
                    .iter()
                    .map(|(i, k)| {
                        let l = &elements[*i].geometry.local;
                        let p = |j: usize| nalgebra::Vector2::new(l[j][0], l[j][1]);
                        let a = p((k + 3) % 4) - p(*k);
                        let b = p((k + 1) % 4) - p(*k);
                        (b.x * a.y - b.y * a.x)
                            .atan2(a.dot(&b))
                            .to_degrees()
                            .rem_euclid(360.0)
                    })
                    .sum();
                if angle > 180.0 + REENTRANT_TOLERANCE_DEG {
                    singular.push((node, SingularityKind::ReentrantCorner));
                }
            }
            // Restraint across the surface: a restrained direction with a
            // component along the normal of an element at the node.
            let normal = |n: usize| -> Vector3<f64> {
                node_elements[&n]
                    .iter()
                    .map(|(i, _)| elements[*i].geometry.rotation.row(2).transpose())
                    .fold(Vector3::zeros(), |a, v| a + v)
                    .normalize()
            };
            let transverse = |n: usize| -> bool {
                let z = normal(n);
                ctx.restrained[n].iter().any(|d| d.dot(&z).abs() > 0.5)
            };
            if transverse(node) {
                let restrained_neighbours = neighbours[&node]
                    .iter()
                    .filter(|n| node_elements.contains_key(n) && transverse(**n))
                    .count();
                match restrained_neighbours {
                    0 => singular.push((node, SingularityKind::PointSupport)),
                    1 => singular.push((node, SingularityKind::LineSupportEnd)),
                    _ => {}
                }
            }
            if ctx.bar_neighbours[node]
                .iter()
                .any(|other| !region_nodes.contains(other))
            {
                singular.push((node, SingularityKind::PointConnection));
            }
        }
        for load in &input.load_cases[case].loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
                && let Some(i) = ctx.labels.iter().position(|l| l == node)
                && region_nodes.contains(&i)
                && force_n.iter().chain(moment_nm).any(|v| *v != 0.0)
                && !singular.contains(&(i, SingularityKind::PointLoad))
            {
                singular.push((i, SingularityKind::PointLoad));
            }
        }
        let points: Vec<SingularPoint> = singular
            .iter()
            .map(|(node, kind)| {
                let largest = node_elements[node]
                    .iter()
                    .map(|(i, _)| shell::quality(&elements[*i].geometry).size_m)
                    .fold(0.0, f64::max);
                SingularPoint {
                    node: ctx.labels[*node].clone(),
                    kind: *kind,
                    position_m: ctx.positions[*node].into(),
                    radius_m: input
                        .settings
                        .shell_singular_radius_m
                        .unwrap_or(SINGULAR_RADIUS_FACTOR * largest),
                }
            })
            .collect();
        let in_zone = |p: &Vector3<f64>| {
            points
                .iter()
                .any(|s| (p - Vector3::from(s.position_m)).norm() <= s.radius_m * (1.0 + 1.0e-9))
        };
        for &i in members {
            let touches = elements[i]
                .nodes
                .iter()
                .any(|n| singular.iter().any(|(s, _)| s == n));
            results[i].singular_zone = touches || in_zone(&elements[i].geometry.center);
        }
        // Nodal smoothing.
        let mut smoothed: BTreeMap<usize, Corner> = BTreeMap::new();
        let mut frames: BTreeMap<usize, (Vector3<f64>, Vector3<f64>)> = BTreeMap::new();
        for (&node, incident) in &node_elements {
            let mut normal = Vector3::zeros();
            let mut x = Vector3::zeros();
            for (i, _) in incident {
                let r = elements[*i].geometry.rotation;
                let w = elements[*i].geometry.area;
                normal += Vector3::new(r[(2, 0)], r[(2, 1)], r[(2, 2)]) * w;
                x += Vector3::new(r[(0, 0)], r[(0, 1)], r[(0, 2)]) * w;
            }
            let normal = normal.normalize();
            let x = (x - normal * x.dot(&normal)).normalize();
            frames.insert(node, (normal, x));
            let mut acc: Corner = ([0.0; 3], [0.0; 3], [0.0; 2]);
            let mut weight = 0.0;
            for (i, k) in incident {
                let (c, s) = element_angle(&elements[*i], &normal, &x);
                let (n, m, q) = &corner_values[*i][*k];
                let w = elements[*i].geometry.area;
                let (n, m, q) = (
                    rotate_tensor(n, c, s),
                    rotate_tensor(m, c, s),
                    rotate_vector(q, c, s),
                );
                for j in 0..3 {
                    acc.0[j] += n[j] * w;
                    acc.1[j] += m[j] * w;
                }
                for (a, qj) in acc.2.iter_mut().zip(q.iter()) {
                    *a += qj * w;
                }
                weight += w;
            }
            for j in 0..3 {
                acc.0[j] /= weight;
                acc.1[j] /= weight;
            }
            for shear in &mut acc.2 {
                *shear /= weight;
            }
            smoothed.insert(node, acc);
        }
        let max_moment = smoothed
            .values()
            .map(|v| principal_max_abs(&v.1))
            .fold(0.0, f64::max);
        let mut max_indicator: f64 = 0.0;
        for &i in members {
            let mut worst: f64 = 0.0;
            for (k, node) in elements[i].nodes.iter().enumerate() {
                let (normal, x) = frames[node];
                let (c, s) = element_angle(&elements[i], &normal, &x);
                let m = rotate_tensor(&corner_values[i][k].1, c, s);
                let sm = smoothed[node].1;
                for j in 0..3 {
                    worst = worst.max((sm[j] - m[j]).abs());
                }
            }
            let indicator = if max_moment > 0.0 {
                worst / max_moment
            } else {
                0.0
            };
            results[i].recovery_indicator = indicator;
            max_indicator = max_indicator.max(indicator);
        }
        let mut peak_regular: Option<(f64, usize)> = None;
        let mut peak_singular: Option<f64> = None;
        let mut max_translation = (0.0, None);
        for (&node, values) in &smoothed {
            let p = ctx.positions[node];
            let zone = singular.iter().any(|(s, _)| *s == node) || in_zone(&p);
            let principal = principal_max_abs(&values.1);
            if zone {
                peak_singular = Some(peak_singular.map_or(principal, |v: f64| v.max(principal)));
            } else if peak_regular.is_none_or(|(v, _)| principal > v) {
                peak_regular = Some((principal, node));
            }
            let d = displacements[node];
            let t = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if max_translation.1.is_none() || t > max_translation.0 {
                max_translation = (t, Some(node));
            }
            node_results.push(ShellNodeResult {
                node: ctx.labels[node].clone(),
                region: (*region).into(),
                membrane_n_per_m: values.0,
                moment_nm_per_m: values.1,
                shear_n_per_m: values.2,
                principal_moment_max_abs_nm_per_m: principal,
                singular_zone: zone,
            });
        }
        let mut split = shell::EnergySplit::default();
        for &i in members {
            let e = energies[i];
            split.membrane += e.membrane;
            split.bending += e.bending;
            split.shear += e.shear;
            split.drilling += e.drilling;
        }
        let slender = area > 0.0 && area.sqrt() / (thickness_area / area) >= LOCKING_SLENDERNESS;
        let flexural = split.bending + split.shear;
        let locking_suspected = slender
            && flexural > 1.0e-12 * split.total().max(f64::MIN_POSITIVE)
            && split.shear > LOCKING_SHEAR_FRACTION * flexural;
        region_results.push(ShellRegionResult {
            region: (*region).into(),
            elements: members.len(),
            nodes: region_nodes.len(),
            strain_energy_j: split.total(),
            membrane_energy_j: split.membrane,
            bending_energy_j: split.bending,
            shear_energy_j: split.shear,
            drilling_energy_j: split.drilling,
            max_translation_m: max_translation.0,
            max_translation_node: max_translation.1.map(|n| ctx.labels[n].clone()),
            peak_moment_regular_nm_per_m: peak_regular.map(|p| p.0),
            peak_moment_regular_node: peak_regular.map(|p| ctx.labels[p.1].clone()),
            peak_moment_singular_nm_per_m: peak_singular,
            singular_points: points,
            locking_suspected,
            max_recovery_indicator: max_indicator,
            recovery_method: RECOVERY_METHOD.into(),
            peaks_usable_for_design: false,
        });
    }
    (results, node_results, region_results)
}

/// cos and sin of the angle from the nodal x axis to the element x axis,
/// measured about the nodal normal.
fn element_angle(e: &ShellElement, normal: &Vector3<f64>, x: &Vector3<f64>) -> (f64, f64) {
    let r = e.geometry.rotation;
    let ex = Vector3::new(r[(0, 0)], r[(0, 1)], r[(0, 2)]);
    let ex = ex - normal * ex.dot(normal);
    let angle = x.cross(&ex).dot(normal).atan2(x.dot(&ex));
    (angle.cos(), angle.sin())
}
