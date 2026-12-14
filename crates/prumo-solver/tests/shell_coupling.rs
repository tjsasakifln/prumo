//! PRU-024 with the shells of PRU-023: bars, walls and slabs coupled only by
//! explicit constraints (never by coincident positions), the semi-rigid
//! diaphragm with the membrane stiffness of the slab, and the column–slab
//! connection distributed over the column section by rigid links.
//! Tolerances and expectations are fixed here, before each comparison.
#![allow(clippy::needless_range_loop)]
mod common;
use common::*;
use nalgebra::{Matrix3, Vector3};
use prumo_solver::convergence::{self, ConvergenceStatus};
use prumo_solver::*;

/// Exact constraints, no discretization error between the compared models.
const EXACT: f64 = 1.0e-8;

const CONCRETE_E: f64 = 30.0e9;
const CONCRETE_NU: f64 = 0.2;

fn codes(result: &AnalysisResult) -> Vec<String> {
    result.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn link(id: &str, master: &str, slave: &str, coupled: [bool; 6]) -> RigidLink {
    RigidLink {
        id: id.into(),
        master_node: master.into(),
        slave_node: slave.into(),
        coupled,
    }
}

const ALL: [bool; 6] = [true; 6];
const TRANSLATIONS: [bool; 6] = [true, true, true, false, false, false];

/// Structured quadrilateral grid in a plane: node (i, j) at
/// origin + i·du·u + j·dv·v. Elements are counter-clockwise about u × v.
struct Grid {
    prefix: String,
    origin: Vector3<f64>,
    u: Vector3<f64>,
    v: Vector3<f64>,
    nu: usize,
    nv: usize,
    du: f64,
    dv: f64,
    thickness: f64,
    e: f64,
}

impl Grid {
    fn id(&self, i: usize, j: usize) -> String {
        format!("{}{i}_{j}", self.prefix)
    }
    fn point(&self, i: usize, j: usize) -> [f64; 3] {
        (self.origin + self.u * (i as f64 * self.du) + self.v * (j as f64 * self.dv)).into()
    }
    fn nodes(&self) -> Vec<Node> {
        let mut out = Vec::new();
        for j in 0..=self.nv {
            for i in 0..=self.nu {
                out.push(node(&self.id(i, j), self.point(i, j)));
            }
        }
        out
    }
    fn shells(&self, rename: &dyn Fn(&str) -> String) -> Vec<Shell> {
        let normal: [f64; 3] = self.u.cross(&self.v).into();
        let mut out = Vec::new();
        for j in 0..self.nv {
            for i in 0..self.nu {
                out.push(Shell {
                    id: format!("{}e{i}_{j}", self.prefix),
                    region: self.prefix.clone(),
                    nodes: [
                        self.id(i, j),
                        self.id(i + 1, j),
                        self.id(i + 1, j + 1),
                        self.id(i, j + 1),
                    ]
                    .map(|n| rename(&n)),
                    thickness_m: self.thickness,
                    material: ShellMaterialProperties {
                        elastic_modulus_pa: self.e,
                        poisson_ratio: CONCRETE_NU,
                    },
                    normal,
                    local_x: self.u.into(),
                    formulation: ShellFormulation::Mitc4,
                });
            }
        }
        out
    }
    fn pressure(&self, q: f64) -> Vec<Load> {
        let mut out = Vec::new();
        for j in 0..self.nv {
            for i in 0..self.nu {
                out.push(Load::ShellTraction {
                    shell: format!("{}e{i}_{j}", self.prefix),
                    traction_pa: [0.0, 0.0, -q],
                });
            }
        }
        out
    }
}

fn column_section(side: f64) -> SectionProperties {
    let i = side.powi(4) / 12.0;
    props(side * side, i, i, 0.141 * side.powi(4))
}

// ------------------------------------------------- semi-rigid vs rigid floor

const FLOOR_A: f64 = 6.0;
const STOREY: f64 = 3.0;
const FX: f64 = 100.0e3;
const FY: f64 = 50.0e3;

/// Columns: (x, y, side of the square steel section). The stiffer left side
/// moves the centre of rigidity off the centre of the slab.
const COLUMNS: [(f64, f64, f64); 4] = [
    (0.0, 0.0, 0.16),
    (0.0, 4.0, 0.16),
    (6.0, 0.0, 0.10),
    (6.0, 4.0, 0.10),
];

#[derive(Clone, Copy, PartialEq)]
enum Floor {
    Rigid,
    SemiRigid,
    Unlinked,
}

/// Slab 6 × 4 m (12 × 8 shells) at z = 3 m on four cantilever columns. Each
/// column top T is a node of its own, tied to the coincident slab corner by
/// an explicit link of the three translations: the column carries no moment
/// from the slab and its lateral stiffness is 3EI/H³.
fn floor(kind: Floor, slab_e: f64) -> AnalysisInput {
    let slab = Grid {
        prefix: "s".into(),
        origin: Vector3::new(0.0, 0.0, STOREY),
        u: Vector3::x(),
        v: Vector3::y(),
        nu: 12,
        nv: 8,
        du: 0.5,
        dv: 0.5,
        thickness: 0.15,
        e: slab_e,
    };
    let mut nodes = slab.nodes();
    let mut members = Vec::new();
    let mut supports = Vec::new();
    let mut links = Vec::new();
    for (k, (x, y, side)) in COLUMNS.iter().enumerate() {
        let (base, top) = (format!("B{k}"), format!("T{k}"));
        nodes.push(node(&base, [*x, *y, 0.0]));
        nodes.push(node(&top, [*x, *y, STOREY]));
        members.push(frame(
            &format!("P{k}"),
            &base,
            &top,
            [1.0, 0.0, 0.0],
            column_section(*side),
        ));
        supports.push(fixed(&base));
        let corner = slab.id((x / 0.5).round() as usize, (y / 0.5).round() as usize);
        if kind != Floor::Unlinked {
            links.push(link(&format!("L{k}"), &corner, &top, TRANSLATIONS));
        }
    }
    // Load at the slab node (3.0, 3.0): above the centre line y = 2.
    let mut model = input(
        nodes,
        members,
        supports,
        vec![case(
            "vento",
            vec![nodal(&slab.id(6, 6), [FX, FY, 0.0], [0.0; 3])],
        )],
    );
    model.shells = slab.shells(&|n| n.to_owned());
    model.coupling.rigid_links = links;
    let master = slab.id(6, 4);
    let g = slab_e / (2.0 * (1.0 + CONCRETE_NU));
    let in_plane = InPlaneProperties {
        thickness_m: 0.15,
        elastic_modulus_pa: slab_e,
        shear_modulus_pa: g,
        opening_ratio: 0.0,
        max_deformation_ratio: 0.1,
        max_opening_ratio: 0.3,
    };
    match kind {
        Floor::Rigid => model.coupling.diaphragms.push(Diaphragm {
            id: "D1".into(),
            kind: DiaphragmKind::Rigid,
            master_node: master,
            nodes: slab.nodes().into_iter().map(|n| n.id).collect(),
            mass_centre_m: Some([3.0, 2.0, STOREY]),
            in_plane: Some(in_plane),
        }),
        Floor::SemiRigid => model.coupling.diaphragms.push(Diaphragm {
            id: "D1".into(),
            kind: DiaphragmKind::SemiRigid,
            master_node: master,
            nodes: [(0, 0), (0, 8), (12, 0), (12, 8)]
                .iter()
                .map(|(i, j)| slab.id(*i, *j))
                .collect(),
            mass_centre_m: Some([3.0, 2.0, STOREY]),
            in_plane: Some(in_plane),
        }),
        Floor::Unlinked => {}
    }
    model
}

/// Rigid floor on cantilever springs, written by hand: unknowns (u, v, θ) of
/// the point (0, 0); column k moves (u − θ·y, v + θ·x).
fn hand_floor() -> (Vec<[f64; 2]>, [f64; 2]) {
    let mut k = Matrix3::zeros();
    let (mut sk, mut skx, mut sky) = (0.0, 0.0, 0.0);
    for (x, y, side) in COLUMNS {
        let c = 3.0 * E * side.powi(4) / 12.0 / STOREY.powi(3);
        k += c * Matrix3::new(1.0, 0.0, -y, 0.0, 1.0, x, -y, x, x * x + y * y);
        sk += c;
        skx += c * x;
        sky += c * y;
    }
    let (xf, yf) = (3.0, 3.0);
    let f = Vector3::new(FX, FY, -FX * yf + FY * xf);
    let q = k.lu().solve(&f).unwrap();
    let tops = COLUMNS
        .iter()
        .map(|(x, y, _)| [q.x - q.z * y, q.y + q.z * x])
        .collect();
    (tops, [skx / sk, sky / sk])
}

#[test]
fn rigid_diaphragm_on_shell_slab_matches_the_hand_solution() {
    let result = solved(&floor(Floor::Rigid, CONCRETE_E));
    let (tops, centre) = hand_floor();
    for (k, expected) in tops.iter().enumerate() {
        let d = displacement(&result, 0, &format!("T{k}"));
        close(d[0], expected[0], EXACT, 1.0e-12);
        close(d[1], expected[1], EXACT, 1.0e-12);
    }
    let report = &result.coupling.as_ref().unwrap().diaphragms[0];
    let rc = report.rigidity_centre_m.unwrap();
    close(rc[0], centre[0], 1.0e-7, 1.0e-9);
    close(rc[1], centre[1], 1.0e-7, 1.0e-9);
    // Thick concrete slab on slender columns: the screening criterion passes.
    assert!(report.in_plane_check.as_ref().unwrap().passed);
    assert!(report.in_plane_distortion.is_empty());
    // The link forces carry the whole horizontal load into the columns.
    let shear: f64 = result.cases[0]
        .constraint_forces
        .iter()
        .filter(|f| f.constraint.starts_with('L'))
        .map(|f| f.force_n[0])
        .sum();
    close(shear.abs(), FX, 1.0e-8, 1.0e-6);
}

#[test]
fn semirigid_diaphragm_uses_the_membrane_and_tends_to_the_rigid_floor() {
    let (tops, _) = hand_floor();
    let error = |result: &AnalysisResult| {
        let scale = tops.iter().fold(0.0_f64, |m, t| m.max(t[0].hypot(t[1])));
        (0..4)
            .map(|k| {
                let d = displacement(result, 0, &format!("T{k}"));
                (d[0] - tops[k][0]).hypot(d[1] - tops[k][1]) / scale
            })
            .fold(0.0, f64::max)
    };
    // Concrete slab: stiff in its plane compared with the columns.
    let stiff = solved(&floor(Floor::SemiRigid, CONCRETE_E));
    let report = &stiff.coupling.as_ref().unwrap().diaphragms[0];
    assert_eq!(report.kind, DiaphragmKind::SemiRigid);
    assert_eq!(report.dependent_dofs, 0, "no constraint in the plane");
    assert!(report.rigidity_centre_m.is_none());
    let distortion = &report.in_plane_distortion[0];
    assert!(distortion.ratio < 0.01, "{distortion:?}");
    assert!(error(&stiff) < 0.01, "{}", error(&stiff));
    assert!(codes(&stiff).contains(&"semirigid_diaphragm_hypothesis".into()));
    assert!(codes(&stiff).contains(&"in_plane_distortion".into()));
    // The fitted rigid motion matches the hand solution of the rigid floor.
    let (u, v, t) = {
        let r = &distortion.rigid_translation_m;
        (r[0], r[1], distortion.rigid_rotation_rad)
    };
    let mean = tops
        .iter()
        .fold([0.0, 0.0], |a, p| [a[0] + p[0] / 4.0, a[1] + p[1] / 4.0]);
    close(u, mean[0], 0.02, 0.0);
    close(v, mean[1], 0.02, 0.0);
    let hand_theta = (tops[2][1] - tops[0][1]) / FLOOR_A;
    close(t, hand_theta, 0.02, 0.0);

    // Slab 1000 times softer in its plane: the rigid hypothesis would hide
    // relevant deformation, and both the screening criterion of the rigid
    // diaphragm and the measured distortion say so.
    let soft_e = CONCRETE_E / 1000.0;
    let soft = solved(&floor(Floor::SemiRigid, soft_e));
    let measured = &soft.coupling.as_ref().unwrap().diaphragms[0].in_plane_distortion[0];
    assert!(measured.ratio > 0.1, "{measured:?}");
    assert!(error(&soft) > 0.05, "{}", error(&soft));
    assert!(codes(&soft).contains(&"rigid_hypothesis_would_hide_deformation".into()));
    let rigid_soft = solved(&floor(Floor::Rigid, soft_e));
    let check = rigid_soft.coupling.as_ref().unwrap().diaphragms[0]
        .in_plane_check
        .clone()
        .unwrap();
    assert!(!check.passed, "{check:?}");
    assert!(codes(&rigid_soft).contains(&"rigid_diaphragm_deformation_relevant".into()));
    // Slab softness does not change the rigid floor: exact elimination.
    for k in 0..4 {
        let d = displacement(&rigid_soft, 0, &format!("T{k}"));
        close(d[0], tops[k][0], EXACT, 1.0e-12);
        close(d[1], tops[k][1], EXACT, 1.0e-12);
    }
}

#[test]
fn semirigid_diaphragm_requires_shell_nodes_and_coincidence_does_not_connect() {
    // A node outside the shells: refused with the node.
    let mut model = floor(Floor::SemiRigid, CONCRETE_E);
    model.coupling.diaphragms[0].nodes.push("T0".into());
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "semirigid_diaphragm_requires_shells")
        .unwrap();
    assert_eq!(d.node.as_deref(), Some("T0"));
    assert_eq!(d.constraint.as_deref(), Some("D1"));
    // Same geometry without the explicit links: the slab and the column tops
    // only coincide in space; the slab floats and the engine reports a
    // mechanism instead of joining them.
    let result = analyse(&floor(Floor::Unlinked, CONCRETE_E));
    assert_eq!(result.status, AnalysisStatus::SingularMechanism);
    assert!(result.cases.is_empty());
}

// ----------------------------------------------- wall–slab–beam by links

/// Wall in the plane y = 0 (x 0..4, z 0..3, 8 × 6 shells) fixed at its base;
/// slab at z = 3 (x 0..4, y 0..3, 8 × 6 shells) whose edge y = 0 meets the
/// wall top; beam along x at y = 3, z = 3 resting on two pinned posts and
/// carrying the free slab edge. `joined`: the slab edge uses the wall nodes.
/// Otherwise the slab has nodes of its own, tied by `links` when given.
fn wall_slab(joined: bool, links: bool) -> AnalysisInput {
    let wall = Grid {
        prefix: "w".into(),
        origin: Vector3::zeros(),
        u: Vector3::x(),
        v: Vector3::z(),
        nu: 8,
        nv: 6,
        du: 0.5,
        dv: 0.5,
        thickness: 0.2,
        e: CONCRETE_E,
    };
    let slab = Grid {
        prefix: "s".into(),
        origin: Vector3::new(0.0, 0.0, 3.0),
        u: Vector3::x(),
        v: Vector3::y(),
        nu: 8,
        nv: 6,
        du: 0.5,
        dv: 0.5,
        thickness: 0.12,
        e: CONCRETE_E,
    };
    let edge = |n: &str| -> String {
        // Slab node (i, 0) ↔ wall top node (i, 6).
        match n.strip_prefix('s').and_then(|r| r.strip_suffix("_0")) {
            Some(i) if joined => format!("w{i}_6"),
            _ => n.to_owned(),
        }
    };
    let mut nodes = wall.nodes();
    nodes.extend(slab.nodes().into_iter().filter(|n| edge(&n.id) == n.id));
    // Beam along the far slab edge, on the slab nodes of that edge (the bar
    // and the shells share those nodes by declaration of the model).
    let mut members = Vec::new();
    let mut supports: Vec<Support> = (0..=8).map(|i| fixed(&wall.id(i, 0))).collect();
    let section = props(0.06, 1.8e-4, 4.5e-4, 3.0e-4);
    for i in 0..8 {
        members.push(frame(
            &format!("V{i}"),
            &slab.id(i, 6),
            &slab.id(i + 1, 6),
            [0.0, 1.0, 0.0],
            section,
        ));
    }
    for i in [0, 8] {
        let base = format!("PB{i}");
        nodes.push(node(&base, [i as f64 * 0.5, 3.0, 0.0]));
        members.push(truss(
            &format!("PT{i}"),
            &base,
            &slab.id(i, 6),
            [1.0, 0.0, 0.0],
            0.01,
        ));
        supports.push(pinned(&base));
    }
    let mut loads = slab.pressure(8.0e3);
    loads.push(nodal(&slab.id(8, 6), [20.0e3, 0.0, 0.0], [0.0; 3]));
    let mut model = input(nodes, members, supports, vec![case("q", loads)]);
    model.shells = wall.shells(&|n| n.to_owned());
    model.shells.extend(slab.shells(&edge));
    if !joined && links {
        for i in 0..=8 {
            model.coupling.rigid_links.push(link(
                &format!("J{i}"),
                &wall.id(i, 6),
                &slab.id(i, 0),
                ALL,
            ));
        }
    }
    model
}

#[test]
fn wall_slab_beam_joined_by_explicit_links_equal_shared_nodes() {
    let shared = solved(&wall_slab(true, false));
    let linked = solved(&wall_slab(false, true));
    let scale = shared.cases[0]
        .displacements
        .iter()
        .flat_map(|d| d.translation_m.unwrap_or([0.0; 3]))
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    for d in &shared.cases[0].displacements {
        let other = displacement(&linked, 0, &d.node);
        let t = d.translation_m.unwrap();
        for a in 0..3 {
            close(other[a], t[a], 0.0, EXACT * scale);
        }
    }
    for i in 0..=8 {
        let a = displacement(&linked, 0, &format!("w{i}_6"));
        let b = displacement(&linked, 0, &format!("s{i}_0"));
        for k in 0..6 {
            close(b[k], a[k], 0.0, 1.0e-15);
        }
    }
    let base = |r: &AnalysisResult| -> f64 {
        (0..=8).map(|i| reaction(r, 0, &format!("w{i}_0"))[2]).sum()
    };
    close(base(&linked), base(&shared), EXACT, 1.0e-6);
    // Energy of the linked model equals the work of the shared one.
    let energy = linked.cases[0].strain_energy_j.unwrap();
    close(energy, shared.cases[0].external_work_j, 1.0e-7, 0.0);
    // Without the links the slab only touches the wall in space: mechanism.
    let floating = analyse(&wall_slab(false, false));
    assert_eq!(floating.status, AnalysisStatus::SingularMechanism);
}

// ------------------------------------- column–slab over the column section

const SLAB: f64 = 4.8;
const COLUMN: f64 = 0.6;
const Q: f64 = 10.0e3;
const SITES: [(f64, f64); 4] = [(1.2, 1.2), (3.6, 1.2), (1.2, 3.6), (3.6, 3.6)];

/// Slab 4.8 × 4.8 m, t = 0.2 m, on four 0.6 × 0.6 m concrete columns fixed at
/// the base, uniform pressure. The column top is the slab node at the column
/// axis. `section`: every slab node inside the column section is tied to it
/// by a rigid link (all degrees); otherwise the column touches one node.
fn column_slab(n: usize, section: bool) -> AnalysisInput {
    let h = SLAB / n as f64;
    let slab = Grid {
        prefix: "s".into(),
        origin: Vector3::new(0.0, 0.0, STOREY),
        u: Vector3::x(),
        v: Vector3::y(),
        nu: n,
        nv: n,
        du: h,
        dv: h,
        thickness: 0.2,
        e: CONCRETE_E,
    };
    let mut nodes = slab.nodes();
    let mut members = Vec::new();
    let mut supports = Vec::new();
    let mut links = Vec::new();
    let concrete = MaterialProperties {
        elastic_modulus_pa: CONCRETE_E,
        shear_modulus_pa: CONCRETE_E / (2.0 * (1.0 + CONCRETE_NU)),
        thermal_expansion_per_k: None,
    };
    for (k, (x, y)) in SITES.iter().enumerate() {
        let (ci, cj) = ((x / h).round() as usize, (y / h).round() as usize);
        let top = slab.id(ci, cj);
        let base = format!("B{k}");
        nodes.push(node(&base, [*x, *y, 0.0]));
        let mut column = frame(
            &format!("P{k}"),
            &base,
            &top,
            [1.0, 0.0, 0.0],
            column_section(COLUMN),
        );
        column.material = concrete;
        members.push(column);
        supports.push(fixed(&base));
        if section {
            let reach = (0.5 * COLUMN / h).round() as usize;
            for j in cj - reach..=cj + reach {
                for i in ci - reach..=ci + reach {
                    if (i, j) != (ci, cj) {
                        links.push(link(&format!("C{k}_{i}_{j}"), &top, &slab.id(i, j), ALL));
                    }
                }
            }
        }
    }
    let mut model = input(nodes, members, supports, vec![case("q", slab.pressure(Q))]);
    model.shells = slab.shells(&|n| n.to_owned());
    model.coupling.rigid_links = links;
    model
}

struct Series {
    work: Vec<f64>,
    base_moment: Vec<f64>,
    centre: Vec<f64>,
    sizes: Vec<f64>,
}

fn series(section: bool) -> Series {
    let mut out = Series {
        work: Vec::new(),
        base_moment: Vec::new(),
        centre: Vec::new(),
        sizes: Vec::new(),
    };
    for n in [16, 32, 64] {
        let result = solved(&column_slab(n, section));
        out.work.push(result.cases[0].external_work_j);
        // Base moment of the column at (1.2, 1.2) about the global Y axis.
        out.base_moment.push(reaction(&result, 0, "B0")[4]);
        out.centre
            .push(displacement(&result, 0, &format!("s{}_{}", n / 2, n / 2))[2]);
        out.sizes.push(SLAB / n as f64);
        // Vertical equilibrium: four columns carry q·A.
        let total: f64 = (0..4)
            .map(|k| reaction(&result, 0, &format!("B{k}"))[2])
            .sum();
        close(total, Q * SLAB * SLAB, 1.0e-9, 0.0);
    }
    out
}

/// Registered before the run: with the section tied rigidly, work, centre
/// deflection and column moment converge with the criteria of PRU-023; with a
/// single node, the moment transmitted to the column is a concentrated couple
/// on a plate (singular rotation) and does not converge.
#[test]
fn column_section_links_converge_where_a_single_node_does_not() {
    let section = series(true);
    let point = series(false);
    let assess = |s: &Series, values: &[f64], criteria| {
        convergence::assess(values, &s.sizes, criteria, false)
    };
    let work = assess(&section, &section.work, convergence::ENERGY);
    let centre = assess(&section, &section.centre, convergence::DISPLACEMENT);
    let moment = assess(&section, &section.base_moment, convergence::MOMENT);
    let point_moment = assess(&point, &point.base_moment, convergence::MOMENT);
    let point_work = assess(&point, &point.work, convergence::ENERGY);
    eprintln!("seção: trabalho {work:?}\nflecha {centre:?}\nmomento {moment:?}");
    eprintln!("nó único: trabalho {point_work:?}\nmomento {point_moment:?}");
    assert_eq!(work.status, ConvergenceStatus::Converged, "{work:?}");
    assert_eq!(centre.status, ConvergenceStatus::Converged, "{centre:?}");
    assert_eq!(moment.status, ConvergenceStatus::Converged, "{moment:?}");
    assert_ne!(
        point_moment.status,
        ConvergenceStatus::Converged,
        "{point_moment:?}"
    );
    // The single-node moment keeps falling by more than 10 % per halving.
    let m = &point.base_moment;
    assert!(((m[2] - m[1]) / m[1]).abs() > 0.1, "{m:?}");
    assert!(((m[1] - m[0]) / m[0]).abs() > 0.1, "{m:?}");
    // Both connections carry the same load: the section changes the
    // transfer, not the equilibrium (checked in `series`).
}
