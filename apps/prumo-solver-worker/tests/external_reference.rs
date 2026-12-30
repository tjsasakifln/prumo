//! PRU-021 a PRU-023, PRU-025, PRU-026 e PRU-028: binário distribuível do worker contra
//! motores de terceiros (OpenSees e PyNite). Modelos e tolerâncias foram
//! versionados em `protocol.json` antes da primeira comparação; os valores vêm
//! de `scripts/external_reference.py`, que não usa código do Prumo.
use prumo_solver::process::{self, WorkerLimits};
use prumo_solver::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/prumo-verification/fixtures/external")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(directory().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn json(name: &str) -> Value {
    serde_json::from_str(&read(name)).unwrap()
}

type Table = BTreeMap<String, Vec<f64>>;

fn table(reference: &Value, key: &str) -> Table {
    reference[key]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, row)| {
            let row = row.as_array().unwrap();
            (
                id.clone(),
                row.iter().map(|v| v.as_f64().unwrap()).collect(),
            )
        })
        .collect()
}

/// Maior diferença absoluta e maior módulo de referência nas colunas pedidas.
/// Exige o mesmo conjunto de identificadores nos dois lados.
fn deviation(ours: &Table, theirs: &Table, columns: &[usize]) -> (f64, f64, String) {
    assert_eq!(
        ours.keys().collect::<Vec<_>>(),
        theirs.keys().collect::<Vec<_>>()
    );
    let (mut worst, mut scale, mut place) = (0.0_f64, 0.0_f64, String::new());
    for (id, reference) in theirs {
        for column in columns {
            let Some(expected) = reference.get(*column) else {
                continue; // rotação de nó só de treliça: fora dos dois modelos
            };
            let difference = (ours[id][*column] - expected).abs();
            assert!(difference.is_finite(), "{id} coluna {column}");
            scale = scale.max(expected.abs());
            if difference > worst {
                worst = difference;
                place = format!("{id} coluna {column}");
            }
        }
    }
    (worst, scale, place)
}

/// Resultado do worker para o modelo registrado.
fn solve(name: &str) -> AnalysisResult {
    let input: AnalysisInput = serde_json::from_str(&read(&format!("{name}.input.json"))).unwrap();
    let result = process::run_worker(
        Path::new(env!("CARGO_BIN_EXE_prumo-solver-worker")),
        &input,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{name}: {:#?}",
        result.diagnostics
    );
    result
}

fn compare(name: &str) {
    let protocol = json("protocol.json");
    let spec = &protocol["cases"][name];
    let result = solve(name);
    let case = &result.cases[0];
    let displacements: Table = case
        .displacements
        .iter()
        .map(|d| {
            let mut row = d.translation_m.unwrap().to_vec();
            row.extend(d.rotation_rad.into_iter().flatten());
            (d.node.clone(), row)
        })
        .collect();
    let reactions: Table = case
        .reactions
        .iter()
        .map(|r| (r.node.clone(), [r.force_n, r.moment_nm].concat()))
        .collect();
    let ends: Table = case
        .members
        .iter()
        .map(|m| (m.member.clone(), m.end_forces_local.concat()))
        .collect();
    let engines = spec["engines"].as_array().unwrap();
    assert!(!engines.is_empty() && spec["tolerances"]["translation"].is_number());
    let mut failures = Vec::new();
    for engine in engines {
        let engine = engine.as_str().unwrap();
        let reference = json(&format!("{name}.{engine}.json"));
        for (quantity, key, ours, columns) in [
            (
                "translation",
                "displacements",
                &displacements,
                vec![0, 1, 2],
            ),
            ("rotation", "displacements", &displacements, vec![3, 4, 5]),
            ("reaction_force", "reactions", &reactions, vec![0, 1, 2]),
            ("reaction_moment", "reactions", &reactions, vec![3, 4, 5]),
            (
                "member_end_force",
                "member_end_forces",
                &ends,
                vec![0, 1, 2, 6, 7, 8],
            ),
            (
                "member_end_moment",
                "member_end_forces",
                &ends,
                vec![3, 4, 5, 9, 10, 11],
            ),
        ] {
            // O protocolo diz quais grandezas o caso compara.
            let Some(tolerance) = spec["tolerances"][quantity].as_f64() else {
                continue;
            };
            let (worst, scale, place) = deviation(ours, &table(&reference, key), &columns);
            let relative = if scale > 0.0 { worst / scale } else { worst };
            println!("{name} {engine} {quantity}: {relative:.3e} (limite {tolerance:.0e}) {place}");
            if relative > tolerance {
                failures.push(format!("{engine} {quantity} {relative:.3e} em {place}"));
            }
        }
    }
    assert!(failures.is_empty(), "{name}: {failures:#?}");
}

#[test]
fn spatial_frame_euler_bernoulli_matches_opensees_and_pynite() {
    compare("frame-euler-bernoulli");
}

#[test]
fn spatial_frame_timoshenko_matches_opensees() {
    compare("frame-timoshenko");
}

#[test]
fn frame_with_hinges_and_support_springs_matches_opensees_and_pynite() {
    compare("frame-releases-springs");
}

#[test]
fn irregular_space_truss_matches_opensees() {
    compare("space-truss");
}

#[test]
fn irregular_floor_on_columns_under_gravity_matches_opensees() {
    compare("floor-gravity");
}

#[test]
fn irregular_floor_on_columns_under_lateral_load_matches_opensees() {
    compare("floor-lateral");
}

/// Frequências e massas efetivas. Modos de frequências próximas não ocorrem
/// nestes casos; a massa efetiva não depende do sinal do modo.
fn compare_modes(name: &str) {
    let protocol = json("protocol.json");
    let tolerances = &protocol["cases"][name]["tolerances"];
    let reference = json(&format!("{name}.opensees.json"));
    let result = solve(name);
    let modes = &result.modal.as_ref().unwrap().modes;
    let numbers = |v: &Value| -> Vec<f64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect()
    };
    let frequencies = numbers(&reference["frequencies_hz"]);
    let masses: Vec<Vec<f64>> = reference["effective_mass_kg"]
        .as_array()
        .unwrap()
        .iter()
        .map(numbers)
        .collect();
    assert_eq!(modes.len(), frequencies.len());
    let scale = masses.iter().flatten().fold(0.0_f64, |m, v| m.max(*v));
    let (mut worst_f, mut worst_m) = (0.0_f64, 0.0_f64);
    for ((mode, frequency), mass) in modes.iter().zip(&frequencies).zip(&masses) {
        worst_f = worst_f.max((mode.frequency_hz - frequency).abs() / frequency);
        for (a, b) in mode.effective_mass_kg.iter().zip(mass) {
            worst_m = worst_m.max((a - b).abs() / scale);
        }
    }
    println!("{name} opensees frequency: {worst_f:.3e} effective_mass: {worst_m:.3e}");
    assert!(
        worst_f <= tolerances["frequency"].as_f64().unwrap(),
        "{worst_f}"
    );
    assert!(
        worst_m <= tolerances["effective_mass"].as_f64().unwrap(),
        "{worst_m}"
    );
}

#[test]
fn natural_modes_with_nodal_masses_match_opensees() {
    compare_modes("modal-nodal-mass");
}

#[test]
fn natural_modes_with_consistent_mass_match_opensees() {
    compare_modes("modal-consistent");
}

#[test]
fn p_delta_portal_matches_opensees() {
    compare("second-order-p-delta");
}

#[test]
fn corotational_portal_matches_opensees() {
    compare("second-order-corotational");
}

/// Superposição de todos os modos contra integração direta de Newmark.
#[test]
fn base_motion_history_of_the_portal_matches_opensees() {
    let name = "history-base";
    let tolerances = json("protocol.json")["cases"][name]["tolerances"].clone();
    let reference = json(&format!("{name}.opensees.json"));
    let every = reference["every"].as_f64().unwrap() as usize;
    let result = solve(name);
    let report = &result.dynamic.as_ref().unwrap().histories[0];
    let rows = |v: &Value| -> Vec<Vec<f64>> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect()
    };
    let (mut worst, mut scale) = (0.0_f64, 0.0_f64);
    for node in &report.monitored {
        let expected = rows(&reference["displacement"][&node.node]);
        assert_eq!(expected.len(), report.steps / every + 1);
        for (k, row) in expected.iter().enumerate() {
            for (a, b) in node.displacement[k * every].iter().zip(row) {
                worst = worst.max((a - b).abs());
                scale = scale.max(b.abs());
            }
        }
    }
    // A referência é amostrada a cada `every` passos; o extremo do Prumo é o
    // de todos os passos, logo nunca menor.
    let base = rows(&reference["base_force"])
        .iter()
        .fold(0.0_f64, |m, r| m.max(r[0].abs()));
    let ours = report.base_force[0].value.abs();
    println!(
        "{name} deslocamento {:.3e} força na base {ours} {base}",
        worst / scale
    );
    assert!(worst / scale <= tolerances["history_displacement"].as_f64().unwrap());
    assert!(ours >= base * (1.0 - tolerances["history_base_force"].as_f64().unwrap()));
}

/// O protocolo cobre todos os arquivos de entrada e nenhum caso sem motor.
#[test]
fn protocol_lists_every_versioned_model() {
    let protocol = json("protocol.json");
    let mut listed: Vec<String> = protocol["cases"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let mut files: Vec<String> = std::fs::read_dir(directory())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".input.json").map(str::to_owned)
        })
        .collect();
    listed.sort();
    files.sort();
    assert_eq!(listed, files);
}
