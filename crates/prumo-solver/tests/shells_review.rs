//! PRU-023: regressões dos achados da revisão independente (empenamento,
//! giro no plano, convergência, normal declarada, apoios, viga-parede).
//! Toda tolerância é fixada antes da comparação.
#![allow(clippy::needless_range_loop)]
mod common;
use common::{close, displacement};
use nalgebra::Vector3;
use prumo_solver::shell::{self, ShellElement, ShellMaterial, TransverseShear, Vector24};
use prumo_solver::*;
use std::f64::consts::PI;

const F: SupportCondition = SupportCondition::Fixed;
const O: SupportCondition = SupportCondition::Free;

fn shell_of(id: &str, nodes: [String; 4], t: f64, e: f64, nu: f64, normal: [f64; 3]) -> Shell {
    Shell {
        id: id.into(),
        region: "r".into(),
        nodes,
        thickness_m: t,
        material: ShellMaterialProperties {
            elastic_modulus_pa: e,
            poisson_ratio: nu,
        },
        normal,
        local_x: [1.0, 0.0, 0.0],
        formulation: ShellFormulation::Mitc4,
    }
}

fn input(
    nodes: Vec<Node>,
    shells: Vec<Shell>,
    supports: Vec<Support>,
    loads: Vec<Load>,
) -> AnalysisInput {
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "revisão".into(),
        nodes,
        members: Vec::new(),
        supports,
        load_cases: vec![LoadCase {
            id: "c".into(),
            loads,
        }],
        settings: SolverSettings::default(),
        shells,
        coupling: Default::default(),
    }
}

fn normal_of(p: &[[f64; 3]; 4]) -> [f64; 3] {
    let a = Vector3::from(p[2]) - Vector3::from(p[0]);
    let b = Vector3::from(p[3]) - Vector3::from(p[1]);
    let n = a.cross(&b).normalize();
    [n.x, n.y, n.z]
}

// ------------------------------------------------------------------- A1

/// Elemento empenado (|w|/√A = 0,02 e 0,05, o limite): uma rotação
/// rígida não pode armazenar energia. Antes da correção: 316 J.
#[test]
fn warped_element_stores_no_energy_in_rigid_motion() {
    let h = 0.04 / 2.0; // |w| = h/2·... ver abaixo: nós alternados ±h/2·2
    let points = [
        Vector3::new(0.0, 0.0, h),
        Vector3::new(1.0, 0.0, -h),
        Vector3::new(1.0, 1.0, h),
        Vector3::new(0.0, 1.0, -h),
    ];
    let g = shell::geometry(&points, &Vector3::z(), &Vector3::x()).unwrap();
    let q = shell::quality(&g);
    close(q.warp_ratio, 0.02, 1e-9, 0.0);
    let e = ShellElement::new(
        "e".into(),
        "r".into(),
        [0, 1, 2, 3],
        g,
        0.2,
        ShellMaterial { e: 30e9, nu: 0.2 },
        TransverseShear::Mitc4,
        1e-3,
        Vec::new(),
    );
    // Movimento rígido: translação a + rotação ω (rad) em torno da origem.
    let a = Vector3::new(1e-3, -2e-3, 3e-3);
    let omega = Vector3::new(1e-3, 2e-3, -1.5e-3);
    let mut u = Vector24::zeros();
    for (k, p) in points.iter().enumerate() {
        let d = a + omega.cross(p);
        for i in 0..3 {
            u[6 * k + i] = d[i];
            u[6 * k + 3 + i] = omega[i];
        }
    }
    let rigid = e.energy(&e.local_displacements(&u)).total();
    // Escala: energia de um estado deformado de mesma amplitude.
    let mut v = Vector24::zeros();
    v[6 * 2 + 2] = 1e-3;
    let elastic = e.energy(&e.local_displacements(&v)).total();
    assert!(elastic > 0.0);
    assert!(
        rigid <= 1e-10 * elastic,
        "energia em movimento rígido {rigid} J (elástica {elastic} J)"
    );
    // Também no limite aceito, |w|/√A = 0,05.
    let points2 = points.map(|p| Vector3::new(p.x, p.y, 2.5 * p.z));
    let g2 = shell::geometry(&points2, &Vector3::z(), &Vector3::x()).unwrap();
    close(shell::quality(&g2).warp_ratio, 0.05, 1e-9, 0.0);
    let e2 = ShellElement::new(
        "e".into(),
        "r".into(),
        [0, 1, 2, 3],
        g2,
        0.2,
        ShellMaterial { e: 30e9, nu: 0.2 },
        TransverseShear::Mitc4,
        1e-3,
        Vec::new(),
    );
    let mut u2 = Vector24::zeros();
    for (k, p) in points2.iter().enumerate() {
        let d = a + omega.cross(p);
        for i in 0..3 {
            u2[6 * k + i] = d[i];
            u2[6 * k + 3 + i] = omega[i];
        }
    }
    let rigid2 = e2.energy(&e2.local_displacements(&u2)).total();
    assert!(rigid2 <= 1e-10 * elastic, "{rigid2}");
}

/// Placa torcida z = c·x·y com pressão: antes da correção o motor recusava por
/// `equilibrium_not_satisfied` já com empenamento 0,0025.
#[test]
fn twisted_plate_with_pressure_is_in_equilibrium() {
    for c in [0.01, 0.1, 0.5, 1.0] {
        let n = 8;
        let id = |i: usize, j: usize| format!("n{i}_{j}");
        let z = |x: f64, y: f64| c * (x - 0.5) * (y - 0.5);
        let mut nodes = Vec::new();
        let mut supports = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                let (x, y) = (i as f64 / n as f64, j as f64 / n as f64);
                nodes.push(common::node(&id(i, j), [x, y, z(x, y)]));
                if i == 0 || i == n || j == 0 || j == n {
                    supports.push(common::support(&id(i, j), [F, F, F, O, O, O]));
                }
            }
        }
        let mut shells = Vec::new();
        let mut loads = Vec::new();
        let mut area = 0.0;
        for j in 0..n {
            for i in 0..n {
                let ids = [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)];
                let p = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)].map(|(a, b)| {
                    let (x, y) = (a as f64 / n as f64, b as f64 / n as f64);
                    [x, y, z(x, y)]
                });
                let name = format!("e{i}_{j}");
                // Área da faceta plana média: ½|d₁ × d₂|.
                let d1 = Vector3::from(p[2]) - Vector3::from(p[0]);
                let d2 = Vector3::from(p[3]) - Vector3::from(p[1]);
                area += 0.5 * d1.cross(&d2).norm();
                shells.push(shell_of(&name, ids, 0.01, 1e9, 0.3, normal_of(&p)));
                loads.push(Load::ShellTraction {
                    shell: name,
                    traction_pa: [0.0, 0.0, -1e3],
                });
            }
        }
        let result = analyse(&input(nodes, shells, supports, loads));
        assert_eq!(
            result.status,
            AnalysisStatus::Solved,
            "c = {c}: {:#?}",
            result.diagnostics
        );
        let warp = result.shell_mesh.as_ref().unwrap().max_warp_ratio;
        assert!(warp > 0.0 && warp < 0.05, "{warp}");
        let rz: f64 = result.cases[0].reactions.iter().map(|r| r.force_n[2]).sum();
        // Tração vertical uniforme sobre as facetas planas médias.
        close(rz, 1e3 * area, 1e-9, 0.0);
        assert!(result.cases[0].equilibrium.passed);
    }
}

/// Viga torcida de MacNeal e Harder (1985): L = 12, largura 1,1, torção de 90°,
/// t = 0,32, E = 29e6, ν = 0,22, engastada na raiz; carga unitária na ponta.
/// Referência (mesma fonte): 5,424e-3 (carga no plano da ponta) e 1,754e-3
/// (carga normal à ponta). Tolerância registrada: 3 % com malha 4 × 24.
#[test]
fn twisted_beam_matches_macneal_harder() {
    let (nl, nw) = (24, 4);
    let point = |i: usize, j: usize| {
        let x = 12.0 * i as f64 / nl as f64;
        let s = -0.55 + 1.1 * j as f64 / nw as f64;
        let th = PI / 2.0 * x / 12.0;
        [x, s * th.cos(), s * th.sin()]
    };
    let id = |i: usize, j: usize| format!("t{i}_{j}");
    let mut nodes = Vec::new();
    let mut supports = Vec::new();
    for i in 0..=nl {
        for j in 0..=nw {
            nodes.push(common::node(&id(i, j), point(i, j)));
            if i == 0 {
                supports.push(common::support(&id(i, j), [F; 6]));
            }
        }
    }
    let mut shells = Vec::new();
    for i in 0..nl {
        for j in 0..nw {
            let ids = [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)];
            let p = [
                point(i, j),
                point(i + 1, j),
                point(i + 1, j + 1),
                point(i, j + 1),
            ];
            shells.push(shell_of(
                &format!("e{i}_{j}"),
                ids,
                0.32,
                29e6,
                0.22,
                normal_of(&p),
            ));
        }
    }
    let solve = |direction: [f64; 3], alpha: f64| {
        let loads: Vec<Load> = (0..=nw)
            .map(|j| {
                let w = if j == 0 || j == nw { 0.5 } else { 1.0 } / nw as f64;
                common::nodal(
                    &id(nl, j),
                    [direction[0] * w, direction[1] * w, direction[2] * w],
                    [0.0; 3],
                )
            })
            .collect();
        let mut model = input(nodes.clone(), shells.clone(), supports.clone(), loads);
        model.settings.shell_drilling_factor = alpha;
        let result = analyse(&model);
        assert_eq!(
            result.status,
            AnalysisStatus::Solved,
            "{:#?}",
            result.diagnostics
        );
        let warp = result.shell_mesh.as_ref().unwrap().max_warp_ratio;
        assert!(warp > 0.01 && warp < 0.05, "{warp}");
        let tip: f64 = (0..=nw)
            .map(|j| {
                let d = displacement(&result, 0, &id(nl, j));
                d[0] * direction[0] + d[1] * direction[1] + d[2] * direction[2]
            })
            .sum::<f64>()
            / (nw + 1) as f64;
        let drilling = result
            .diagnostics
            .iter()
            .any(|d| d.code == "drilling_energy_significant");
        (tip, drilling)
    };
    // α = 1 (padrão, γ = G·t, recomendação de Hughes e Brezzi) e α = 0,1:
    // dentro de 3 % e sem aviso de giro.
    for alpha in [1.0, 0.1] {
        for (direction, reference) in [([0.0, 0.0, 1.0], 5.424e-3), ([0.0, 1.0, 0.0], 1.754e-3)] {
            let (tip, drilling) = solve(direction, alpha);
            println!(
                "viga torcida α = {alpha} {direction:?}: {tip:.5e} (ref. {reference:.3e}, razão {:.4})",
                tip / reference
            );
            close(tip, reference, 0.03, 0.0);
            assert!(!drilling);
        }
    }
    // α = 1e-3 (padrão anterior): 32 % mais flexível; a penalidade guarda
    // cerca de 24 % da energia e o motor avisa.
    let (tip, drilling) = solve([0.0, 0.0, 1.0], 1.0e-3);
    println!("viga torcida α = 1e-3: razão {:.4}", tip / 5.424e-3);
    assert!(drilling);
}

/// Caso do revisor: placa 4 × 4 m, t = 0,2 m, momento de 10 kN·m em torno da
/// normal no nó central. O giro θz depende só da penalidade; o motor avisa.
#[test]
fn moment_about_the_normal_is_reported_as_drilling_dependent() {
    let n = 4;
    let id = |i: usize, j: usize| format!("p{i}_{j}");
    let mut nodes = Vec::new();
    let mut supports = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            nodes.push(common::node(&id(i, j), [i as f64, j as f64, 0.0]));
            if i == 0 || i == n || j == 0 || j == n {
                supports.push(common::support(&id(i, j), [F; 6]));
            }
        }
    }
    let mut shells = Vec::new();
    for j in 0..n {
        for i in 0..n {
            shells.push(shell_of(
                &format!("e{i}_{j}"),
                [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)],
                0.2,
                30e9,
                0.2,
                [0.0, 0.0, 1.0],
            ));
        }
    }
    let loads = vec![common::nodal(&id(2, 2), [0.0; 3], [0.0, 0.0, 10e3])];
    let mut rotations = Vec::new();
    for alpha in [1.0, 1.0e-2] {
        let mut model = input(
            nodes.clone(),
            shells.clone(),
            supports.clone(),
            loads.clone(),
        );
        model.settings.shell_drilling_factor = alpha;
        let result = analyse(&model);
        assert_eq!(result.status, AnalysisStatus::Solved);
        let codes: Vec<&str> = result.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"drilling_moment_load"), "{codes:?}");
        assert!(codes.contains(&"drilling_energy_significant"), "{codes:?}");
        rotations.push(displacement(&result, 0, &id(2, 2))[5]);
    }
    // θz muda com α: é por isso que o aviso existe.
    assert!(rotations[1] > 5.0 * rotations[0], "{rotations:?}");
}

/// Normal declarada a 45° da geometria: recusa com código, sem correção.
#[test]
fn declared_normal_far_from_the_geometry_is_refused() {
    let nodes = vec![
        common::node("a", [0.0, 0.0, 0.0]),
        common::node("b", [1.0, 0.0, 0.0]),
        common::node("c", [1.0, 1.0, 0.0]),
        common::node("d", [0.0, 1.0, 0.0]),
    ];
    let k = 0.5_f64.sqrt();
    let ids = ["a", "b", "c", "d"].map(String::from);
    for (normal, refused) in [([0.0, k, k], true), ([0.0, 0.2, (0.96_f64).sqrt()], false)] {
        let model = input(
            nodes.clone(),
            vec![shell_of("e", ids.clone(), 0.01, 1e9, 0.3, normal)],
            ["a", "b", "c", "d"]
                .iter()
                .map(|n| common::support(n, [F; 6]))
                .collect(),
            Vec::new(),
        );
        let result = analyse(&model);
        assert_eq!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "shell_normal_mismatch"),
            refused,
            "{normal:?}"
        );
    }
}

// ------------------------------------------------------------------- M2, B1

#[test]
fn divergent_or_plateau_sequences_are_never_converged() {
    use prumo_solver::convergence::{self, ConvergenceStatus};
    let sizes = [0.1, 0.05, 0.02];
    // 1000 + 1/h: diverge com o refinamento (ordem negativa).
    let values = sizes.map(|h| 1000.0 + 1.0 / h);
    for singular in [false, true] {
        let a = convergence::assess(&values, &sizes, convergence::DISPLACEMENT, singular);
        assert_ne!(a.status, ConvergenceStatus::Converged, "{a:?}");
    }
    // Patamar só nas duas malhas finas depois de grande variação.
    let a = convergence::assess(
        &[10.0, 50.0, 50.0],
        &[0.4, 0.2, 0.1],
        convergence::DISPLACEMENT,
        false,
    );
    assert_eq!(a.status, ConvergenceStatus::NotConverged, "{a:?}");
    // Contraprova: segunda ordem regular continua convergida, ordem ≈ 2.
    let h = [0.4, 0.2, 0.1];
    let a = convergence::assess(
        &h.map(|h| 1.0 + 0.01 * h * h),
        &h,
        convergence::DISPLACEMENT,
        false,
    );
    assert_eq!(a.status, ConvergenceStatus::Converged, "{a:?}");
    close(a.observed_order.unwrap(), 2.0, 1e-9, 0.0);
    // Ordem não uniforme (r21 ≠ r32) com divergência: antes saía positiva.
    let h = [0.1, 0.05, 0.02];
    let a = convergence::assess(
        &h.map(|h| 1.0 - 0.001 / h),
        &h,
        convergence::DISPLACEMENT,
        false,
    );
    assert_ne!(a.status, ConvergenceStatus::Converged, "{a:?}");
}

// ------------------------------------------------------------------- B2

/// Placa 8 × 8 apoiada no contorno com (a) apoio pontual interior cujo vizinho
/// tem restrição só no plano, e (b) linha de apoios transversais (parede) com
/// duas pontas. Antes: (a) escondido pela restrição no plano; (b) pontas não
/// marcadas.
#[test]
fn point_supports_and_line_support_ends_are_singular() {
    let n = 8;
    let id = |i: usize, j: usize| format!("q{i}_{j}");
    let mut nodes = Vec::new();
    let mut supports = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            nodes.push(common::node(
                &id(i, j),
                [i as f64 / n as f64, j as f64 / n as f64, 0.0],
            ));
            if i == 0 || i == n || j == 0 || j == n {
                supports.push(common::support(&id(i, j), [F, F, F, O, O, O]));
            }
        }
    }
    supports.push(common::support(&id(5, 5), [O, O, F, O, O, O]));
    supports.push(common::support(&id(6, 5), [F, F, O, O, O, O]));
    for i in 2..=4 {
        supports.push(common::support(&id(i, 2), [O, O, F, O, O, O]));
    }
    let mut shells = Vec::new();
    let mut loads = Vec::new();
    for j in 0..n {
        for i in 0..n {
            let name = format!("e{i}_{j}");
            shells.push(shell_of(
                &name,
                [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)],
                0.01,
                1e9,
                0.3,
                [0.0, 0.0, 1.0],
            ));
            loads.push(Load::ShellTraction {
                shell: name,
                traction_pa: [0.0, 0.0, -1e3],
            });
        }
    }
    let result = analyse(&input(nodes, shells, supports, loads));
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let points = &result.cases[0].shell_regions[0].singular_points;
    let kind_of = |node: &str| -> Vec<SingularityKind> {
        points
            .iter()
            .filter(|p| p.node == node)
            .map(|p| p.kind)
            .collect()
    };
    assert_eq!(kind_of(&id(5, 5)), vec![SingularityKind::PointSupport]);
    assert!(kind_of(&id(6, 5)).is_empty());
    assert_eq!(kind_of(&id(2, 2)), vec![SingularityKind::LineSupportEnd]);
    assert_eq!(kind_of(&id(4, 2)), vec![SingularityKind::LineSupportEnd]);
    assert!(kind_of(&id(3, 2)).is_empty());
    // Contorno inteiramente apoiado: nenhum nó do contorno é singular.
    assert!(
        points
            .iter()
            .all(|p| !p.node.ends_with("_0") && !p.node.starts_with("q0_"))
    );
}

// ------------------------------------------------------------------- B6

/// Viga-parede em balanço no plano (membrana Q4 bilinear): L = 10 m, altura
/// 1 m, t = 0,1 m, E = 30 GPa, ν = 0, força P = 10 kN na ponta (plano).
/// Referência: Timoshenko, δ = PL³/3EI + PL/(κGA), κ = 5/6. Expectativas
/// registradas antes: malha 10 × 1 rígida demais (razão < 0,9, travamento da
/// Q4 em flexão no plano, conhecido); malha 40 × 4 dentro de 5 %.
#[test]
fn in_plane_bending_stiffness_of_the_bilinear_membrane_is_quantified() {
    let (l, h, t, e, p): (f64, f64, f64, f64, f64) = (10.0, 1.0, 0.1, 30e9, 10e3);
    let i = t * h * h * h / 12.0;
    let g = e / 2.0;
    let reference = p * l.powi(3) / (3.0 * e * i) + p * l / (5.0 / 6.0 * g * t * h);
    let mut ratios = Vec::new();
    for (nl, nh) in [(10, 1), (20, 2), (40, 4)] {
        let id = |a: usize, b: usize| format!("w{a}_{b}");
        let mut nodes = Vec::new();
        let mut supports = Vec::new();
        for a in 0..=nl {
            for b in 0..=nh {
                nodes.push(common::node(
                    &id(a, b),
                    [l * a as f64 / nl as f64, h * b as f64 / nh as f64, 0.0],
                ));
                // Fora do plano tudo preso: só a membrana trabalha.
                let c = if a == 0 { [F; 6] } else { [O, O, F, F, F, O] };
                supports.push(common::support(&id(a, b), c));
            }
        }
        let mut shells = Vec::new();
        for a in 0..nl {
            for b in 0..nh {
                shells.push(shell_of(
                    &format!("e{a}_{b}"),
                    [id(a, b), id(a + 1, b), id(a + 1, b + 1), id(a, b + 1)],
                    t,
                    e,
                    0.0,
                    [0.0, 0.0, 1.0],
                ));
            }
        }
        let loads: Vec<Load> = (0..=nh)
            .map(|b| {
                let w = if b == 0 || b == nh { 0.5 } else { 1.0 } / nh as f64;
                common::nodal(&id(nl, b), [0.0, p * w, 0.0], [0.0; 3])
            })
            .collect();
        let result = analyse(&input(nodes, shells, supports, loads));
        assert_eq!(
            result.status,
            AnalysisStatus::Solved,
            "{:#?}",
            result.diagnostics
        );
        let tip = (0..=nh)
            .map(|b| displacement(&result, 0, &id(nl, b))[1])
            .sum::<f64>()
            / (nh + 1) as f64;
        println!(
            "viga-parede {nl}×{nh}: {tip:.5e} m, referência {reference:.5e}, razão {:.4}",
            tip / reference
        );
        ratios.push(tip / reference);
    }
    assert!(ratios[0] < 0.9, "{ratios:?}");
    close(ratios[2], 1.0, 0.05, 0.0);
}
