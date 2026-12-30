//! PRU-021, PRU-022, PRU-023 e PRU-025: binário distribuível do worker contra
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

fn compare(name: &str) {
    let protocol = json("protocol.json");
    let spec = &protocol["cases"][name];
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
    assert!(!engines.is_empty());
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
            let tolerance = spec["tolerances"][quantity].as_f64().unwrap();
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
