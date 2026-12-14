//! PRU-021: painel "Análise linear" com widgets reais e o processo de cálculo real.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::LengthUnit;
use prumo_domain::model::ModelEdit;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn edit(host: &ProjectService, revision: u64, value: Value) -> prumo_domain::Project {
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    host.edit_model(revision, edit).unwrap()
}

fn material(modulus_gpa: f64) -> Value {
    json!({"name":"Aço","family":"steel","elastic_modulus":{"value":modulus_gpa,"unit":"gigapascal"},
        "density":{"value":7850,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.3})
}

/// Balanço de 4 m, seção 0,2 x 0,4 m, carga de 10 kN na ponta.
fn cantilever(path: &Path) -> (ProjectService, Uuid, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Balanço MCP", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":material(200.0)}),
    );
    let material_id = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Retângulo",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
            "revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,
        "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.2,"height_m":0.4}}}}),
    );
    let point =
        |x: f64| json!({"point":"coordinates","position":{"values":[x,0,0],"unit":"metre"}});
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
        "name":"Viga","kind":"beam","path":{"kind":"straight","start":point(0.0),"end":point(4.0)},
        "material_id":material_id,"sections":[{"fraction":0,"section_id":section}],
        "variation":"constant","alignment":"centroid",
        "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
        "connections":[null,null]}}}),
    );
    let member = &project.model.analytical_members[0];
    let (start, end) = (member.start_node_id, member.end_node_id);
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
        "name":"Engaste","node_id":start,"frame":{"kind":"engineering"},
        "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
        "template":"fixed","justification":"Bloco de ensaio."}}}),
    );
    edit(
        &host,
        project.revision,
        json!({"edit":"add_nodal_action","action":{"name":"Ponta","application_node_id":end,
        "force":{"values":[0,0,-10],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
    (host, material_id, end)
}

fn run_panel(desktop: &mut Desktop, expected: &str) {
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 1600.0))
        .build_ui(|ui| desktop.render(ui));
    if harness.query_by_label("Executar análise linear").is_none() {
        harness.get_by_label("Análise linear").click();
        harness.run();
    }
    harness.get_by_label("Executar análise linear").click();
    harness.step();
    let deadline = Instant::now() + Duration::from_secs(25);
    while harness.query_by_label(expected).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        harness.step();
    }
    assert!(harness.query_by_label(expected).is_some(), "{expected}");
}

#[test]
fn analysis_panel_runs_in_background_and_marks_the_result_stale() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("analysis.prumo");
    let (host, material_id, _) = cantilever(&path);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    let revision = desktop.project.as_ref().unwrap().revision;
    run_panel(
        &mut desktop,
        "Resolvido. Confira equilíbrio, condicionamento e diagnósticos.",
    );
    assert!(!desktop.view.is_error, "{}", desktop.view.notice);
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved");
    assert_eq!(report["engineering_release"], false);
    assert!(desktop.view.analysis.current);
    // O registro criou uma revisão sem alterar o modelo, e a interface a recarregou.
    assert_eq!(desktop.project.as_ref().unwrap().revision, revision + 1);

    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    edit(
        &host,
        host.read().unwrap().revision,
        json!({"edit":"set_material","material_id":material_id,"material":material(210.0)}),
    );
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 1600.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Reabrir / atualizar").click();
        harness.run();
        // Novo contexto egui: o painel recolhível começa fechado.
        harness.get_by_label("Análise linear").click();
        harness.run();
        assert!(
            harness
                .query_by_label("Resultado obsoleto: o modelo, o material, a seção, um apoio ou uma ação mudou depois do cálculo.")
                .is_some()
        );
    }
    assert!(!desktop.view.analysis.current);
}

#[test]
fn legacy_member_is_refused_before_calculation_with_location() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("legacy.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Legado", LengthUnit::Metre).unwrap();
    host.add_member(project.revision, "Viga antiga", [0.0; 3], [4.0, 0.0, 0.0])
        .unwrap();
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    let before = std::fs::read(&path).unwrap();
    run_panel(
        &mut desktop,
        "Modelo recusado antes do cálculo. Veja os motivos abaixo.",
    );
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "refused_by_translation");
    assert!(
        report["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["code"] == "member_without_framing")
    );
    assert!(report["result"].is_null());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
