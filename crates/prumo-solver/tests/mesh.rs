//! PRU-023: mesh generator. Validity, quality, openings, hard points, local
//! refinement, nested refinement and an unstructured plate against the Navier
//! series. Thresholds are constants fixed before the comparison.
mod common;
use common::close;
use prumo_solver::convergence::{self, ConvergenceStatus};
use prumo_solver::mesh::{self, HardPoint, LocalRefinement, MeshError, MeshInput};
use prumo_solver::*;
use std::f64::consts::PI;

const MIN_ANGLE: f64 = 15.0;
const MAX_ANGLE: f64 = 165.0;
const MAX_ASPECT: f64 = 6.0;

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
}

fn slab() -> MeshInput {
    MeshInput {
        outline: rect(0.0, 0.0, 6.0, 4.0),
        holes: vec![rect(2.0, 1.5, 3.0, 2.5)],
        target_size_m: 0.6,
        hard_points: vec![
            HardPoint {
                id: "pilar-canto".into(),
                position: [0.0, 0.0],
                refine: true,
            },
            HardPoint {
                id: "pilar-borda".into(),
                position: [6.0, 2.0],
                refine: true,
            },
            HardPoint {
                id: "pilar-interno".into(),
                position: [4.5, 1.3],
                refine: true,
            },
        ],
        refinement: LocalRefinement::default(),
    }
}

fn on_boundary(p: [f64; 2], rings: &[Vec<[f64; 2]>]) -> bool {
    rings.iter().any(|ring| {
        (0..ring.len()).any(|k| {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            let ab = [b[0] - a[0], b[1] - a[1]];
            let ap = [p[0] - a[0], p[1] - a[1]];
            let t = (ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1]);
            let cross = ap[0] * ab[1] - ap[1] * ab[0];
            (-1e-12..=1.0 + 1e-12).contains(&t) && cross.abs() <= 1e-9
        })
    })
}

#[test]
fn generation_is_deterministic() {
    // Mesma entrada, mesma malha bit a bit, inclusive em outro processo: o
    // gerador não depende da ordem de iteração de tabelas de dispersão.
    let a = mesh::generate(&slab()).unwrap();
    let b = mesh::generate(&slab()).unwrap();
    assert_eq!(a, b);
    assert_eq!(mesh::refine_uniform(&a), mesh::refine_uniform(&b));
}

#[test]
fn slab_with_opening_and_columns_is_valid_and_conserves_area() {
    let input = slab();
    let m = mesh::generate(&input).unwrap();
    let q = &m.quality;
    println!("{q:?}");
    assert_eq!(q.inverted_elements, 0);
    assert!(q.min_jacobian_ratio > 0.0);
    assert!(q.min_angle_deg >= MIN_ANGLE, "{q:?}");
    assert!(q.max_angle_deg <= MAX_ANGLE, "{q:?}");
    assert!(q.max_aspect_ratio <= MAX_ASPECT, "{q:?}");
    close(q.area_m2, 24.0 - 1.0, 1e-12, 0.0);
    assert!(q.area_error <= 1e-12);
    // Hard points are nodes at their exact positions.
    for hp in &input.hard_points {
        let (_, node) = m.hard_nodes.iter().find(|(id, _)| *id == hp.id).unwrap();
        assert_eq!(m.nodes[*node], hp.position);
    }
    // Boundary nodes lie on the declared straight boundary; no node in the opening.
    let rings = [input.outline.clone(), input.holes[0].clone()];
    for (i, p) in m.nodes.iter().enumerate() {
        if m.boundary[i] {
            assert!(on_boundary(*p, &rings), "{p:?}");
        }
        assert!(
            !(p[0] > 2.0 + 1e-12 && p[0] < 3.0 - 1e-12 && p[1] > 1.5 + 1e-12 && p[1] < 2.5 - 1e-12)
        );
    }
    // Every quadrilateral is counter-clockwise (positive area).
    assert!(
        m.quads
            .iter()
            .all(|quad| mesh::quad_area(&m.nodes, quad) > 0.0)
    );
    // Opening corners are registered as features for refinement and singularity.
    assert_eq!(
        m.features
            .iter()
            .filter(|f| f.kind == mesh::FeatureKind::OpeningCorner)
            .count(),
        4
    );
}

#[test]
fn local_refinement_concentrates_elements_at_the_reentrant_corner() {
    // L-shaped slab: reentrant corner at (3, 3). Pre-registered: mean element
    // size within 0.5 m of the corner below 60 % of the mean size beyond 2 m.
    let input = MeshInput {
        outline: vec![
            [0.0, 0.0],
            [6.0, 0.0],
            [6.0, 3.0],
            [3.0, 3.0],
            [3.0, 6.0],
            [0.0, 6.0],
        ],
        holes: vec![],
        target_size_m: 0.8,
        hard_points: vec![],
        refinement: LocalRefinement::default(),
    };
    let m = mesh::generate(&input).unwrap();
    assert_eq!(
        m.features
            .iter()
            .filter(|f| f.kind == mesh::FeatureKind::ReentrantCorner)
            .count(),
        1
    );
    let (mut near, mut far) = (Vec::new(), Vec::new());
    for quad in &m.quads {
        let c = quad.iter().fold([0.0, 0.0], |a, i| {
            [a[0] + m.nodes[*i][0] / 4.0, a[1] + m.nodes[*i][1] / 4.0]
        });
        let d = (c[0] - 3.0).hypot(c[1] - 3.0);
        let size = mesh::quad_area(&m.nodes, quad).sqrt();
        if d < 0.5 {
            near.push(size);
        } else if d > 2.0 {
            far.push(size);
        }
    }
    let mean = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len() as f64;
    println!("perto {:.3} longe {:.3}", mean(&near), mean(&far));
    assert!(mean(&near) < 0.6 * mean(&far));
    assert!(m.quality.min_angle_deg >= MIN_ANGLE);
}

#[test]
fn nested_refinement_keeps_nodes_area_and_quality() {
    let coarse = mesh::generate(&slab()).unwrap().finish();
    let fine = mesh::refine_uniform(&coarse).unwrap();
    let finer = mesh::refine_uniform(&fine).unwrap();
    assert_eq!(fine.quads.len(), 4 * coarse.quads.len());
    assert_eq!(finer.quads.len(), 16 * coarse.quads.len());
    assert_eq!(&fine.nodes[..coarse.nodes.len()], &coarse.nodes[..]);
    assert_eq!(fine.hard_nodes, coarse.hard_nodes);
    close(fine.size_m, coarse.size_m / 2.0, 1e-12, 0.0);
    for m in [&fine, &finer] {
        assert!(m.quality.area_error <= 1e-12);
        assert_eq!(m.quality.inverted_elements, 0);
        assert!(m.quality.min_angle_deg >= MIN_ANGLE * 0.9);
        assert_eq!(m.level, if std::ptr::eq(m, &fine) { 1 } else { 2 });
    }
}

#[test]
fn invalid_geometry_is_refused_with_explicit_errors() {
    let mut bowtie = slab();
    bowtie.outline = vec![[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]];
    bowtie.holes.clear();
    bowtie.hard_points.clear();
    assert!(matches!(
        mesh::generate(&bowtie),
        Err(MeshError::InvalidPolygon(_))
    ));
    let mut outside = slab();
    outside.holes = vec![rect(5.5, 3.5, 7.0, 5.0)];
    assert!(matches!(
        mesh::generate(&outside),
        Err(MeshError::InvalidHole(1))
    ));
    let mut in_opening = slab();
    in_opening.hard_points.push(HardPoint {
        id: "x".into(),
        position: [2.5, 2.0],
        refine: true,
    });
    assert_eq!(
        mesh::generate(&in_opening),
        Err(MeshError::PointOutside("x".into()))
    );
    let mut size = slab();
    size.target_size_m = 0.0;
    assert_eq!(mesh::generate(&size), Err(MeshError::InvalidSize));
    let mut touching = slab();
    touching.holes = vec![rect(2.0, 1.5, 3.0, 2.5), rect(3.0, 1.5, 4.0, 2.5)];
    assert!(mesh::generate(&touching).is_err());
}

#[test]
fn unstructured_plate_converges_to_the_navier_series() {
    // Hard simply supported square plate meshed by the generator (triangles
    // split in quadrilaterals) and refined twice. Pre-registered: finest level
    // within 1 % of the series and deflection `converged` by GCI (2 %).
    let (a, t, e, nu, q): (f64, f64, f64, f64, f64) = (1.0, 0.01, 1.0e9, 0.3, 1.0e3);
    let d = e * t.powi(3) / (12.0 * (1.0 - nu * nu));
    let mut w_ref = 0.0;
    for m in (1..400).step_by(2) {
        for n in (1..400).step_by(2) {
            let alpha2 = ((m * m + n * n) as f64) * PI * PI;
            let ks = 5.0 / 6.0 * e / (2.0 * (1.0 + nu)) * t;
            let qmn = 16.0 * q / (PI * PI * (m * n) as f64);
            w_ref += qmn / (d * alpha2 * alpha2)
                * (1.0 + d * alpha2 / ks)
                * (m as f64 * PI / 2.0).sin()
                * (n as f64 * PI / 2.0).sin();
        }
    }
    let base = mesh::generate(&MeshInput {
        outline: rect(0.0, 0.0, a, a),
        holes: vec![],
        target_size_m: 0.25,
        hard_points: vec![HardPoint {
            id: "centro".into(),
            position: [0.5, 0.5],
            refine: false,
        }],
        refinement: LocalRefinement::default(),
    })
    .unwrap()
    .finish();
    let levels = [
        base.clone(),
        mesh::refine_uniform(&base).unwrap(),
        mesh::refine_uniform(&mesh::refine_uniform(&base).unwrap()).unwrap(),
    ];
    let mut values = Vec::new();
    let mut sizes = Vec::new();
    for m in &levels {
        let nodes: Vec<Node> = m
            .nodes
            .iter()
            .enumerate()
            .map(|(i, p)| common::node(&format!("n{i}"), [p[0], p[1], 0.0]))
            .collect();
        let shells: Vec<Shell> = m
            .quads
            .iter()
            .enumerate()
            .map(|(k, quad)| Shell {
                id: format!("e{k}"),
                region: "placa".into(),
                nodes: quad.map(|i| format!("n{i}")),
                thickness_m: t,
                material: ShellMaterialProperties {
                    elastic_modulus_pa: e,
                    poisson_ratio: nu,
                },
                normal: [0.0, 0.0, 1.0],
                local_x: [1.0, 0.0, 0.0],
                formulation: ShellFormulation::Mitc4,
            })
            .collect();
        let loads = shells
            .iter()
            .map(|s| Load::ShellTraction {
                shell: s.id.clone(),
                traction_pa: [0.0, 0.0, -q],
            })
            .collect();
        use SupportCondition::{Fixed as F, Free as O};
        let supports = m
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, _)| m.boundary[*i])
            .map(|(i, p)| {
                let on_x = p[0].abs() < 1e-12 || (p[0] - a).abs() < 1e-12;
                let on_y = p[1].abs() < 1e-12 || (p[1] - a).abs() < 1e-12;
                common::support(
                    &format!("n{i}"),
                    [
                        F,
                        F,
                        F,
                        if on_x { F } else { O },
                        if on_y { F } else { O },
                        O,
                    ],
                )
            })
            .collect();
        let mut input = common::input(nodes, Vec::new(), supports, vec![common::case("q", loads)]);
        input.shells = shells;
        let result = analyse(&input);
        assert_eq!(
            result.status,
            AnalysisStatus::Solved,
            "{:?}",
            result.diagnostics
        );
        let centre = m.hard_nodes[0].1;
        values.push(-common::displacement(&result, 0, &format!("n{centre}"))[2]);
        sizes.push(m.size_m);
    }
    println!("malha não estruturada: {values:?}, série {w_ref}");
    close(values[2], w_ref, 0.01, 0.0);
    let study = convergence::assess(&values, &sizes, convergence::DISPLACEMENT, false);
    assert_eq!(study.status, ConvergenceStatus::Converged, "{study:?}");
}

#[test]
fn excessive_or_tiny_sizes_are_refused_before_allocating() {
    // Achado A2 da revisão: h = 1e-6 numa laje 6 × 4 alocava 2e7 pontos de
    // contorno. Limites absolutos e estimativa a priori, conferidos em tempo.
    let started = std::time::Instant::now();
    for (h, factor, grading) in [
        (1.0e-6, 0.35, 0.4),
        (0.005, 0.35, 0.4),
        (0.6, 1.0e-6, 0.4),
        (0.6, 0.35, 1.0e-9),
        (0.6, 0.35, 1.0e6),
    ] {
        let mut input = slab();
        input.target_size_m = h;
        input.refinement = LocalRefinement { factor, grading };
        assert!(
            matches!(mesh::generate(&input), Err(MeshError::InvalidSize)),
            "{h} {factor} {grading}"
        );
    }
    // Acima dos mínimos, mas com contagem estimada acima do limite.
    let mut input = slab();
    input.target_size_m = 0.02;
    assert!(matches!(
        mesh::generate(&input),
        Err(MeshError::TooManyElements(_))
    ));
    input.target_size_m = 0.6;
    input.hard_points = (0..1001)
        .map(|k| HardPoint {
            id: format!("p{k}"),
            position: [0.1 + 0.005 * k as f64, 0.2],
            refine: false,
        })
        .collect();
    assert!(matches!(
        mesh::generate(&input),
        Err(MeshError::TooManyElements(_))
    ));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn generation_honours_cancellation() {
    let cancel = std::sync::atomic::AtomicBool::new(true);
    assert!(matches!(
        mesh::generate_with_cancel(&slab(), &cancel),
        Err(MeshError::Cancelled)
    ));
}
