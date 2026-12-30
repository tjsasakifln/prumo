//! PRU-029: resposta dinâmica contra soluções fechadas escritas aqui, sem
//! código do motor. Tolerâncias fixadas antes da comparação.
mod common;
use common::{case, fixed, frame, input, nodal, node, props};
use prumo_solver::dynamics::*;
use prumo_solver::*;
use std::f64::consts::PI;

const L: f64 = 3.0;
const E: f64 = common::E;
const INERTIA: f64 = 8.0e-6;
const MASS: f64 = 1_000.0;

fn origin() -> ValueOrigin {
    ValueOrigin {
        source: "Ensaio".into(),
        justification: "Valor do teste.".into(),
    }
}

/// Pórtico de cisalhamento com `n` massas: colunas em balanço ligadas em
/// série só têm solução simples para uma massa; para duas, usam-se dois
/// balanços independentes em direções diferentes.
fn mast(inertia_z: f64) -> AnalysisInput {
    // Balanço vertical: Iz governa o deslocamento em x (y local = y global).
    let section = props(1.0, INERTIA, inertia_z, 1.0e-3);
    let mut data = input(
        vec![node("base", [0.0; 3]), node("topo", [0.0, 0.0, L])],
        vec![frame("haste", "base", "topo", [0.0, 1.0, 0.0], section)],
        vec![fixed("base")],
        vec![case(
            "vento",
            vec![nodal("topo", [500.0, 0.0, 0.0], [0.0; 3])],
        )],
    );
    data.settings.modal = Some(ModalSettings {
        modes: 2,
        mass_matrix: MassMatrixKind::Lumped,
        segments_per_member: 1,
        max_iterations: 200,
        participation: ParticipationCriterion {
            directions: vec![Direction::X, Direction::Y],
            minimum_ratio: 0.99,
            origin: origin(),
        },
        mass: MassModel {
            density: vec![],
            nodal: vec![NodalMass {
                id: "m".into(),
                node: "topo".into(),
                translational_kg: [MASS; 3],
                rotational_kg_m2: [0.0; 3],
                origin: origin(),
            }],
            load_cases: vec![],
        },
    });
    data
}

/// Frequências circulares à mão: √(3EI/(m·L³)) em x (Iy) e em y (Iz).
fn omega(inertia: f64) -> f64 {
    (3.0 * E * inertia / (MASS * L.powi(3))).sqrt()
}

fn uniform(ratio: f64) -> Damping {
    Damping::Uniform {
        ratio,
        origin: origin(),
    }
}

fn with(mut data: AnalysisInput, dynamic: DynamicSettings) -> AnalysisInput {
    data.settings.dynamic = Some(dynamic);
    data
}

fn history(excitation: Excitation, signal: Signal, step_s: f64, duration_s: f64) -> HistoryRequest {
    HistoryRequest {
        id: "h".into(),
        excitation,
        signal,
        simultaneous: vec![],
        step_s,
        duration_s,
        monitor: vec!["topo".into()],
        origin: origin(),
    }
}

fn one(damping: Damping, request: HistoryRequest) -> DynamicSettings {
    DynamicSettings {
        damping,
        spectra: vec![],
        histories: vec![request],
    }
}

fn dynamic(data: &AnalysisInput) -> DynamicReport {
    let result = analyse(data);
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    assert_eq!(result.input_sha256, input_sha256(data));
    assert_eq!(result.cases.len(), data.load_cases.len());
    result.dynamic.unwrap()
}

fn code(data: &AnalysisInput) -> String {
    let result = analyse(data);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(result.dynamic.is_none() && result.cases.is_empty());
    result
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
        .unwrap()
        .code
        .clone()
}

fn load_case() -> Excitation {
    Excitation::LoadCase {
        case: "vento".into(),
    }
}

#[test]
fn step_load_matches_the_closed_form_at_every_step() {
    const TOLERANCE: f64 = 1e-9;
    let w = omega(INERTIA);
    let period = 2.0 * PI / w;
    let step = period / 40.0;
    let steps = 200;
    let duration = steps as f64 * step;
    let signal = Signal::Points {
        points: vec![[0.0, 1.0], [duration, 1.0]],
    };
    let still = 500.0 * L.powi(3) / (3.0 * E * INERTIA);
    for ratio in [0.0, 0.05, 0.2] {
        let report = dynamic(&with(
            mast(2.0 * INERTIA),
            one(
                uniform(ratio),
                history(load_case(), signal.clone(), step, duration),
            ),
        ));
        let result = &report.histories[0];
        assert!(result.static_correction);
        let wd = w * (1.0 - ratio * ratio).sqrt();
        let samples = &result.monitored[0];
        assert_eq!(samples.displacement.len(), steps + 1);
        for (k, u) in samples.displacement.iter().enumerate() {
            let t = k as f64 * step;
            let decay = (-ratio * w * t).exp();
            let expected =
                still * (1.0 - decay * ((wd * t).cos() + ratio * w / wd * (wd * t).sin()));
            assert!(
                (u[0] - expected).abs() <= TOLERANCE * still,
                "t = {t}: {} {expected}",
                u[0]
            );
            // a = P/m − 2ξω·v − ω²·u, na forma fechada.
            let acceleration =
                500.0 / MASS * decay * ((wd * t).cos() - ratio * w / wd * (wd * t).sin());
            assert!((samples.acceleration[k][0] - acceleration).abs() <= TOLERANCE * 0.5);
        }
        // Primeiro pico em T_d/2: 1 + e^(−ξωT_d/2). Sem amortecimento, 2.
        let top = result.nodes.iter().find(|n| n.node == "topo").unwrap();
        if ratio == 0.0 {
            assert!((top.maximum[0].value - 2.0 * still).abs() <= TOLERANCE * still);
            // Momento na base no mesmo instante do maior cortante.
            let base = result
                .members
                .iter()
                .filter(|m| m.end == 0)
                .max_by(|a, b| {
                    let v = |m: &MemberExtreme| m.concurrent[0][m.component].abs();
                    v(a).total_cmp(&v(b))
                })
                .unwrap();
            let moment = base.concurrent[0][base.component].abs();
            assert!(
                (moment - 2.0 * 500.0 * L).abs() <= 1e-6 * moment,
                "{moment}"
            );
            assert!((result.base_force[0].value.abs() - 1_000.0).abs() <= 1e-5);
        }
    }
}

/// Seno amortecido a partir do repouso: solução completa, com o transitório.
/// A excitação linear por trecho aproxima o seno com erro de ordem 2.
#[test]
fn harmonic_force_converges_to_the_closed_form_with_second_order() {
    let w = omega(INERTIA);
    let (ratio, forced) = (0.04_f64, 0.8 * w);
    let wd = w * (1.0 - ratio * ratio).sqrt();
    let period = 2.0 * PI / w;
    let duration = 6.0 * period;
    let still = 500.0 * L.powi(3) / (3.0 * E * INERTIA);
    let beta = forced / w;
    let d = (1.0 - beta * beta).powi(2) + (2.0 * ratio * beta).powi(2);
    let (a, b) = ((1.0 - beta * beta) / d, -2.0 * ratio * beta / d);
    let exact = |t: f64| {
        // u = a·sen + b·cos + e^(−ξωt)(A·cos + B·sen), com u(0) = v(0) = 0.
        let c = -b;
        let s = (ratio * w * c - a * forced) / wd;
        still
            * (a * (forced * t).sin()
                + b * (forced * t).cos()
                + (-ratio * w * t).exp() * (c * (wd * t).cos() + s * (wd * t).sin()))
    };
    let error = |per_period: usize| {
        let step = period / per_period as f64;
        let signal = Signal::Harmonic {
            amplitude: 1.0,
            angular_frequency_rad_per_s: forced,
            phase_rad: 0.0,
        };
        let report = dynamic(&with(
            mast(2.0 * INERTIA),
            one(uniform(ratio), history(load_case(), signal, step, duration)),
        ));
        report.histories[0].monitored[0]
            .displacement
            .iter()
            .enumerate()
            .map(|(k, u)| (u[0] - exact(k as f64 * step)).abs() / still)
            .fold(0.0, f64::max)
    };
    let (coarse, fine) = (error(40), error(80));
    assert!(fine < 5e-3, "{fine}");
    let order = (coarse / fine).log2();
    assert!((1.9..2.1).contains(&order), "ordem {order}");
}

/// Aceleração constante na base: u relativo = −a/ω²·(1 − cos ωt); a
/// aceleração absoluta é −ω²·u e parte de zero.
#[test]
fn base_acceleration_gives_relative_displacement_and_absolute_acceleration() {
    let w = omega(INERTIA);
    let step = 2.0 * PI / w / 50.0;
    let duration = 100.0 * step;
    let signal = Signal::Points {
        points: vec![[0.0, 2.0], [duration, 2.0]],
    };
    let excitation = Excitation::BaseAcceleration {
        direction: Direction::X,
    };
    let report = dynamic(&with(
        mast(2.0 * INERTIA),
        one(uniform(0.0), history(excitation, signal, step, duration)),
    ));
    let h = &report.histories[0];
    assert!(!h.static_correction);
    let samples = &h.monitored[0];
    for (k, u) in samples.displacement.iter().enumerate() {
        let expected = -2.0 / (w * w) * (1.0 - (w * k as f64 * step).cos());
        assert!((u[0] - expected).abs() <= 1e-9 * 4.0 / (w * w));
        assert!((samples.acceleration[k][0] + w * w * expected).abs() <= 1e-8);
        assert!(u[1].abs() <= 1e-9 * 4.0 / (w * w));
    }
    // Base: força elástica máxima m·2a.
    assert!((h.base_force[0].value.abs() - 4.0 * MASS).abs() <= 1e-5 * MASS);
}

fn spectrum(
    spectra: Vec<DirectionSpectrum>,
    modal_combination: ModalCombination,
    directional_combination: DirectionalCombination,
) -> DynamicSettings {
    DynamicSettings {
        damping: uniform(0.05),
        spectra: vec![SpectrumRequest {
            id: "e".into(),
            spectra,
            modal_combination,
            directional_combination,
            origin: origin(),
        }],
        histories: vec![],
    }
}

fn curve(direction: Direction, points: &[[f64; 2]]) -> DirectionSpectrum {
    DirectionSpectrum {
        direction,
        points: points.to_vec(),
    }
}

#[test]
fn spectral_response_of_two_uncoupled_directions_matches_hand_values() {
    let (wx, wy) = (omega(INERTIA), omega(3.0 * INERTIA));
    let (tx, ty) = (2.0 * PI / wx, 2.0 * PI / wy);
    // Curva linear: Sa = 1 + 2T, dentro de [0; 10].
    let sa = |t: f64| 1.0 + 2.0 * t;
    let line = [[0.0, 1.0], [10.0, 21.0]];
    let (ux, uy) = (sa(tx) / (wx * wx), 0.5 * sa(ty) / (wy * wy));
    let half = [[0.0, 0.5], [10.0, 10.5]];
    let both = vec![curve(Direction::X, &line), curve(Direction::Y, &half)];
    let run = |rule| {
        let report = dynamic(&with(
            mast(3.0 * INERTIA),
            spectrum(both.clone(), ModalCombination::Srss, rule),
        ));
        let s = report.spectra[0].clone();
        assert!(!s.concurrent);
        s
    };
    let rule = DirectionalCombination::Percentage { fraction: 0.3 };
    for s in [run(DirectionalCombination::Srss), run(rule)] {
        let top = s.envelope.displacements[1];
        assert!((top[0] - ux).abs() <= 1e-9 * ux && (top[1] - uy).abs() <= 1e-9 * uy);
        let shear: f64 = s
            .modes
            .iter()
            .filter(|m| m.direction == Direction::X)
            .map(|m| m.base_shear_n)
            .sum();
        assert!((shear - MASS * sa(tx)).abs() <= 1e-6 * shear);
    }
}

/// Dois modos quase iguais na mesma direção: hastes gêmeas com massas 1 % e
/// ligação nenhuma. A combinação completa usa a correlação à mão.
#[test]
fn close_modes_require_the_complete_quadratic_combination() {
    // Eixos da seção a 45°: os dois modos participam de X, com ω próximos.
    let mut data = mast(1.05 * INERTIA);
    let h = std::f64::consts::FRAC_1_SQRT_2;
    data.members[0].local_y = [h, h, 0.0];
    let flat = vec![curve(Direction::X, &[[0.0, 2.0], [10.0, 2.0]])];
    let srss = spectrum(
        flat.clone(),
        ModalCombination::Srss,
        DirectionalCombination::Srss,
    );
    assert_eq!(
        code(&with(data.clone(), srss)),
        "srss_requires_separated_modes"
    );
    let cqc = spectrum(flat, ModalCombination::Cqc, DirectionalCombination::Srss);
    let report = dynamic(&with(data, cqc));
    let (w1, w2) = (omega(INERTIA), omega(1.05 * INERTIA));
    // Cada modo leva metade da massa em X: u_i = ½·Sa/ω_i².
    let (u1, u2) = (1.0 / (w1 * w1), 1.0 / (w2 * w2));
    let (r, xi) = (w2 / w1, 0.05_f64);
    let rho = 8.0 * xi * xi * (1.0 + r) * r.powf(1.5)
        / ((1.0 - r * r).powi(2) + 4.0 * xi * xi * r * (1.0 + r).powi(2));
    assert!(rho > 0.9, "{rho}");
    let x = (u1 * u1 + u2 * u2 + 2.0 * rho * u1 * u2).sqrt();
    let y = (u1 * u1 + u2 * u2 - 2.0 * rho * u1 * u2).sqrt();
    let top = report.spectra[0].envelope.displacements[1];
    assert!((top[0] - x).abs() <= 1e-8 * x, "{} {x}", top[0]);
    assert!((top[1] - y).abs() <= 1e-6 * x, "{} {y}", top[1]);
}

#[test]
fn requests_outside_the_domain_are_refused_with_a_code() {
    let w = omega(INERTIA);
    let period = 2.0 * PI / w;
    let good = || {
        let step = 2.0 * PI / omega(2.0 * INERTIA) / 20.0;
        history(
            load_case(),
            Signal::Points {
                points: vec![[0.0, 0.0], [step, 1.0]],
            },
            step,
            20.0 * step,
        )
    };
    dynamic(&with(mast(2.0 * INERTIA), one(uniform(0.05), good())));
    let check = |expected: &str, edit: &dyn Fn(&mut AnalysisInput)| {
        let mut data = with(mast(2.0 * INERTIA), one(uniform(0.05), good()));
        edit(&mut data);
        assert_eq!(code(&data), expected);
    };
    fn h(data: &mut AnalysisInput) -> &mut HistoryRequest {
        &mut data.settings.dynamic.as_mut().unwrap().histories[0]
    }
    check("dynamic_requires_modes", &|d| d.settings.modal = None);
    check("dynamic_nonlinear_analysis_present", &|d| {
        d.settings.nonlinear = Some(NonlinearSettings::default());
    });
    check("history_step_too_large", &|d| {
        h(d).signal = Signal::Points {
            points: vec![[0.0, 0.0], [period, 1.0]],
        };
        h(d).step_s = period;
        h(d).duration_s = 4.0 * period;
    });
    check("signal_points_off_grid", &|d| {
        let step = h(d).step_s;
        h(d).signal = Signal::Points {
            points: vec![[0.0, 0.0], [1.5 * step, 1.0]],
        };
    });
    check("history_case_unknown", &|d| {
        h(d).excitation = Excitation::LoadCase { case: "x".into() };
    });
    check("history_case_requires_nodal_loads", &|d| {
        d.load_cases[0].loads.push(Load::Distributed {
            member: "haste".into(),
            frame: LoadFrame::Global,
            start_n_per_m: [1.0, 0.0, 0.0],
            end_n_per_m: [1.0, 0.0, 0.0],
        });
    });
    check("monitored_node_invalid", &|d| {
        h(d).monitor = vec!["x".into()]
    });
    check("dynamic_origin_required", &|d| h(d).origin.source.clear());
    check("damping_ratio_out_of_domain", &|d| {
        d.settings.dynamic.as_mut().unwrap().damping = uniform(0.5);
    });
    check("damping_mode_count", &|d| {
        d.settings.dynamic.as_mut().unwrap().damping = Damping::PerMode {
            ratios: vec![0.05],
            origin: origin(),
        };
    });
    check("participation_criterion_not_met", &|d| {
        d.settings.modal.as_mut().unwrap().modes = 1;
    });
    check("spectrum_period_out_of_range", &|d| {
        *d.settings.dynamic.as_mut().unwrap() = spectrum(
            vec![curve(Direction::X, &[[0.0, 1.0], [0.001, 1.0]])],
            ModalCombination::Cqc,
            DirectionalCombination::Srss,
        );
    });
}

/// Mais amortecimento, menor resposta; amortecimento de Rayleigh dá a razão
/// α/(2ω) + βω/2 em cada modo.
#[test]
fn damping_reduces_the_response_and_rayleigh_ratios_follow_the_formula() {
    let w = omega(INERTIA);
    let step = 2.0 * PI / w / 60.0;
    let signal = Signal::Harmonic {
        amplitude: 1.0,
        angular_frequency_rad_per_s: w,
        phase_rad: 0.0,
    };
    let peak = |damping: Damping| {
        let report = dynamic(&with(
            mast(2.0 * INERTIA),
            one(
                damping,
                history(load_case(), signal.clone(), step, 600.0 * step),
            ),
        ));
        (
            report.histories[0].nodes[1].maximum[0].value,
            report.damping_ratios,
        )
    };
    let (a, b, c) = (
        peak(uniform(0.02)).0,
        peak(uniform(0.05)).0,
        peak(uniform(0.1)).0,
    );
    assert!(a > b && b > c);
    let still = 500.0 * L.powi(3) / (3.0 * E * INERTIA);
    // Ressonância com 10 %: regime permanente 1/(2ξ) = 5.
    assert!((c / still - 5.0).abs() < 0.02, "{}", c / still);
    let (alpha, beta) = (0.4, 0.002);
    let ratios = peak(Damping::Rayleigh {
        mass_per_s: alpha,
        stiffness_s: beta,
        origin: origin(),
    })
    .1;
    for (ratio, w) in ratios.iter().zip([w, omega(2.0 * INERTIA)]) {
        assert!((ratio - (alpha / (2.0 * w) + beta * w / 2.0)).abs() < 1e-9);
    }
}

/// O cliente refaz espectro e histórico a partir das respostas unitárias, e
/// confere estas contra as formas modais e a inércia.
#[test]
fn altered_answers_are_refused_by_the_client() {
    let step = 2.0 * PI / omega(2.0 * INERTIA) / 20.0;
    let signal = Signal::Points {
        points: vec![[0.0, 1.0], [step, 1.0]],
    };
    let mut settings = one(
        uniform(0.05),
        history(load_case(), signal, step, 30.0 * step),
    );
    settings.spectra = spectrum(
        vec![curve(Direction::X, &[[0.0, 1.0], [10.0, 1.0]])],
        ModalCombination::Cqc,
        DirectionalCombination::Srss,
    )
    .spectra;
    let data = with(mast(2.0 * INERTIA), settings);
    let honest = analyse(&data);
    let check = |result: &AnalysisResult| {
        recheck(&data, result, &std::sync::atomic::AtomicBool::new(false))
    };
    check(&honest).unwrap();
    type Change = fn(&mut DynamicReport);
    let changes: [(&str, Change); 7] = [
        ("envelope", |r| {
            r.spectra[0].envelope.displacements[1][0] *= 0.99
        }),
        ("cortante", |r| r.spectra[0].modes[0].base_shear_n *= 0.99),
        ("instante", |r| {
            r.histories[0].nodes[1].maximum[0].time_s += 0.01
        }),
        ("amostra", |r| {
            r.histories[0].monitored[0].displacement[7][0] *= 1.01
        }),
        ("concomitante", |r| {
            r.histories[0].members[4].concurrent[0][4] += 50.0
        }),
        ("reação unitária", |r| {
            r.unit_responses[0].reactions[0][0] *= 0.9
        }),
        ("forma unitária", |r| {
            r.unit_responses[0].displacements[1][0] *= 1.001
        }),
    ];
    for (name, change) in changes {
        let mut altered = honest.clone();
        change(altered.dynamic.as_mut().unwrap());
        assert!(check(&altered).is_err(), "{name}");
    }
    let mut missing = honest.clone();
    missing.dynamic = None;
    assert!(check(&missing).is_err());
}

/// Forças medidas em dois pontos agem juntas: a resposta conjunta é a soma
/// das respostas isoladas em cada instante, e casos repetidos são recusados.
#[test]
fn simultaneous_histories_add_at_every_instant() {
    let mut data = mast(INERTIA);
    data.load_cases.push(case(
        "outro",
        vec![nodal("topo", [200.0, 900.0, 0.0], [0.0; 3])],
    ));
    let period = 2.0 * PI * (MASS * L.powi(3) / (3.0 * E * INERTIA)).sqrt();
    let step = period / 40.0;
    let first = Signal::Points {
        points: vec![[0.0, 0.0], [10.0 * step, 1.0], [30.0 * step, -0.5]],
    };
    let second = Signal::Harmonic {
        amplitude: 0.7,
        angular_frequency_rad_per_s: 3.0 / period,
        phase_rad: 0.4,
    };
    let load = |c: &str| Excitation::LoadCase { case: c.into() };
    let request = |id: &str, e, s, simultaneous| HistoryRequest {
        id: id.into(),
        simultaneous,
        monitor: vec!["topo".into()],
        ..history(e, s, step, 120.0 * step)
    };
    let both = vec![CaseSignal {
        case: "outro".into(),
        signal: second.clone(),
    }];
    data.settings.dynamic = Some(DynamicSettings {
        damping: Damping::Uniform {
            ratio: 0.03,
            origin: origin(),
        },
        spectra: vec![],
        histories: vec![
            request("a", load("vento"), first.clone(), vec![]),
            request("b", load("outro"), second.clone(), vec![]),
            request("juntas", load("vento"), first.clone(), both.clone()),
        ],
    });
    let report = analyse(&data).dynamic.unwrap();
    let [a, b, c] = [0, 1, 2].map(|k| &report.histories[k].monitored[0]);
    let mut largest = 0.0_f64;
    for k in 0..a.displacement.len() {
        for d in 0..2 {
            let sum = a.displacement[k][d] + b.displacement[k][d];
            largest = largest.max(sum.abs());
            assert!((c.displacement[k][d] - sum).abs() < 1e-9 * 0.1);
            let sum = a.acceleration[k][d] + b.acceleration[k][d];
            assert!((c.acceleration[k][d] - sum).abs() < 1e-9 * 10.0);
        }
    }
    assert!(largest > 1e-4);
    let repeated = CaseSignal {
        case: "vento".into(),
        signal: second,
    };
    data.settings.dynamic.as_mut().unwrap().histories =
        vec![request("r", load("vento"), first, vec![repeated])];
    let refused = analyse(&data);
    assert!(refused.dynamic.is_none());
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code == "history_case_repeated")
    );
}
