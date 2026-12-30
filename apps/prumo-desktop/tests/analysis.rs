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
        .with_size(eframe::egui::vec2(1400.0, 4000.0))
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

/// PRU-023: laje 4 x 4 m, 0,20 m, sobre quatro pilares 0,3 x 0,3 m de 3 m
/// engastados na base, com 10 kN verticais no topo do pilar da origem.
fn slab_on_columns(path: &Path) -> (ProjectService, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Laje MCP", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":{"name":"Concreto de ensaio","family":"concrete",
        "elastic_modulus":{"value":30,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material_id = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let mut project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Pilar 30x30",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
            "revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,
        "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.3,"height_m":0.3}}}}),
    );
    let corners = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let point = |x: f64, y: f64, z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
    let mut columns = Vec::new();
    for (k, c) in corners.iter().enumerate() {
        let id = Uuid::new_v4();
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("P{}", k + 1),"kind":"column",
            "path":{"kind":"straight","start":point(c[0],c[1],0.0),"end":point(c[0],c[1],3.0)},
            "material_id":material_id,"sections":[{"fraction":0,"section_id":section}],
            "variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
            "connections":[null,null]}}}),
        );
        let base = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [c[0], c[1], 0.0])
            .unwrap()
            .id;
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base P{}", k + 1),"node_id":base,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Bloco de ensaio."}}}),
        );
        columns.push(id);
    }
    project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":{
        "name":"Laje L1","role":"analytical_source","material_id":material_id,
        "frame":{"origin_m":[0.0,0.0,3.0],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":corners.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":0.2,"regions":[],
        "supports":columns.iter().zip(&corners).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]}}}),
    );
    let top = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [0.0, 0.0, 3.0])
        .unwrap()
        .id;
    edit(
        &host,
        project.revision,
        json!({"edit":"add_nodal_action","action":{"name":"Carga","application_node_id":top,
        "force":{"values":[0,0,-10],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
    (host, material_id)
}

const MESH_LABEL: &str = "Tamanho da malha das superfícies (m, vazio = automático)";

#[test]
fn shell_mesh_and_mesh_study_are_shown_with_real_widgets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje.prumo");
    let (host, _) = slab_on_columns(&path);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        // Valor inválido: mensagem e nenhum botão de execução.
        harness.get_by_label(MESH_LABEL).click();
        harness.run();
        harness.get_by_label(MESH_LABEL).type_text("-1");
        harness.run();
        assert!(
            harness
                .query_by_label("Tamanho de malha inválido: informe um número positivo em metros.")
                .is_some()
        );
        assert!(harness.query_by_label("Estudo de malha").is_none());
        harness.key_press_modifiers(
            eframe::egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
            eframe::egui::Key::A,
        );
        harness.run();
        harness.get_by_label(MESH_LABEL).type_text("2");
        harness.run();
        harness.get_by_label("Executar análise linear").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(60);
        while harness.query_by_label("Malha de cascas").is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        assert!(harness.query_by_label("Malha de cascas").is_some());
        assert!(
            harness
                .query_by_label("Picos em pontos singulares (cantos reentrantes, apoios, ligações e cargas pontuais) não são valores de dimensionamento.")
                .is_some()
        );
    }
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["options"]["surfaces"]["target_size_m"], 2.0);
    assert!(report["surfaces"][0]["elements"].as_u64().unwrap() > 0);
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        harness.get_by_label(MESH_LABEL).type_text("2");
        harness.run();
        harness.get_by_label("Estudo de malha").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(120);
        while harness
            .query_by_label("Grandezas do estudo de malha")
            .is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        assert!(
            harness
                .query_by_label("Grandezas do estudo de malha")
                .is_some()
        );
    }
    let study = desktop.view.analysis.study.clone().unwrap();
    assert_eq!(study["levels"].as_array().unwrap().len(), 3);
    assert_eq!(study["engineering_release"], false);
    assert!(desktop.view.analysis.study_current);
}

/// PRU-024: ligação pilar–laje pela seção e condensação pelo painel real.
#[test]
fn section_connection_and_condensation_are_driven_by_real_widgets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje-secao.prumo");
    let (host, _) = slab_on_columns(&path);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    let revision = desktop.project.as_ref().unwrap().revision;
    let found;
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        // Nome de nó inexistente para condensar: mensagem, nada executado.
        let condense = "Nós a condensar (nomes separados por vírgula, opcional)";
        harness.get_by_label(condense).click();
        harness.run();
        harness.get_by_label(condense).type_text("Inexistente");
        harness.run();
        harness.get_by_label("Executar análise linear").click();
        harness.run();
        assert!(
            harness
                .query_by_label("Nó 'Inexistente' não encontrado para condensação.")
                .is_some()
        );
        harness.get_by_label(condense).click();
        harness.run();
        harness.key_press_modifiers(
            eframe::egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
            eframe::egui::Key::A,
        );
        harness.run();
        harness.key_press(eframe::egui::Key::Backspace);
        harness.run();
        harness.get_by_label(MESH_LABEL).click();
        harness.run();
        harness.get_by_label(MESH_LABEL).type_text("2");
        harness.run();
        harness
            .get_by_label("Ligar barras de apoio às cascas pela seção (vínculos rígidos)")
            .click();
        harness.run();
        harness.get_by_label("Executar análise linear").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(60);
        while harness.query_by_label("Malha de cascas").is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        found = harness.query_by_label("Malha de cascas").is_some();
    }
    assert!(
        found,
        "{} {:?}",
        desktop.view.notice,
        desktop
            .view
            .analysis
            .report
            .as_ref()
            .map(|r| r["status"].clone())
    );
    assert!(!desktop.view.is_error, "{}", desktop.view.notice);
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(
        report["options"]["surfaces"]["support_connection"],
        "section"
    );
    assert_eq!(
        report["surfaces"][0]["section_links"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(report["options"].get("substructures").is_none());
    assert_eq!(desktop.project.as_ref().unwrap().revision, revision + 1);
    // Os rótulos do painel mostram as ligações e os graus eliminados.
    let link = report["surfaces"][0]["section_links"][0].clone();
    let dependent = report["result"]["coupling"]["dependent_dofs"].clone();
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 4000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Análise linear").click();
    harness.run();
    let same = report["surfaces"][0]["section_links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["linked_nodes"] == link["linked_nodes"])
        .count();
    assert_eq!(
        harness
            .query_all_by_label(&format!(
                "Ligação pela seção (rectangle): {} nós da malha seguem o nó da barra por vínculos rígidos.",
                link["linked_nodes"]
            ))
            .count(),
        same
    );
    assert!(
        harness
            .query_by_label(&format!(
                "Vínculos: {dependent} graus dependentes eliminados por transformação exata (sem penalidade)."
            ))
            .is_some()
    );
}

/// PRU-027: hipóteses não lineares e análise pelo painel, com o processo real.
#[test]
fn nonlinear_panel_runs_the_shared_service_and_marks_a_changed_law() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nonlinear.prumo");
    let (host, _, tip) = cantilever(&path);
    let member = host.read().unwrap().model.analytical_members[0].id;
    let law_id = Uuid::new_v4();
    let law = |fy: f64| {
        json!({"operation":"put_constitutive_law","id":law_id,"law":{"name":"Aço","quantity":"stress_strain",
            "model":{"bilinear":{"modulus_si":200.0e9,"yield_si":fy,"hardening_modulus_si":0.0,"rule":"kinematic"}},
            "source":"Parâmetros de ensaio declarados no teste."}})
    };
    let section_id = Uuid::new_v4();
    for command in [
        law(250.0e6),
        json!({"operation":"put_fiber_section","id":section_id,"section":{"name":"Fibras",
            "patches":[{"law":law_id,"y_min_m":-0.1,"y_max_m":0.1,"z_min_m":-0.2,"z_max_m":0.2,
                "divisions_y":10,"divisions_z":10}]}}),
        json!({"operation":"put_nonlinear_member","id":Uuid::new_v4(),"member":{"member_id":member,
            "section_id":section_id,"elements":2,"integration_points":3,"justification":"Fibras."}}),
    ] {
        edit(
            &host,
            host.read().unwrap().revision,
            json!({"edit":"edit_mechanics","command":command}),
        );
    }
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    // B6: controle de deslocamento e estudo de seção, para conferir os
    // valores principais mostrados pelo painel.
    desktop.view.nonlinear.options = json!({
        "paths": [
            {"id": "carga", "stages": [{"id": "c", "loads": [{"factor": 1.0}], "increments": 4,
                "control": {"kind": "load"}}]},
            {"id": "deslocamento", "stages": [{"id": "d", "loads": [{"factor": 1.0}], "increments": 4,
                "control": {"kind": "displacement", "node_id": tip, "dof": "uz", "target": -0.002}}]}
        ],
        "section_studies": [{"id": "mk", "section_id": section_id, "axis": "y", "axial_force_n": 0.0,
            "curvatures_per_m": [0.0, 0.001, 0.005, 0.02], "characteristic_length_m": 1.0,
            "tolerance": 1.0e-8}]
    })
    .to_string();
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise não linear física").click();
        harness.run();
        harness.get_by_label("Executar análise não linear").click();
        harness.step();
        let expected = "Todas as trajetórias convergiram. Confira a dependência de trajetória, os estados e os diagnósticos.";
        let deadline = Instant::now() + Duration::from_secs(25);
        while harness.query_by_label(expected).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        assert!(harness.query_by_label(expected).is_some());
        // Valores principais pelo mesmo serviço: deslocamento de controle,
        // rigidez tangente por barra e tabela momento-curvatura.
        assert!(
            !harness
                .query_all_by_label_contains("deslocamento de controle -2.000000e-3")
                .collect::<Vec<_>>()
                .is_empty()
        );
        assert!(
            !harness
                .query_all_by_label_contains("menor rigidez tangente EIz")
                .collect::<Vec<_>>()
                .is_empty()
        );
        assert!(
            harness
                .query_by_label("Estudo mk: 4 pontos momento-curvatura (completo)")
                .is_some()
        );
        harness.get_by_label("Tabela momento-curvatura mk").click();
        harness.run();
        assert!(harness.query_by_label("EI secante (N·m²)").is_some());
    }
    assert!(!desktop.view.is_error, "{}", desktop.view.notice);
    let report = desktop.view.nonlinear.report.clone().unwrap();
    assert_eq!(report["status"], "solved");
    assert_eq!(
        report["result"]["nonlinear"]["physical"]["superposition_valid"],
        false
    );
    assert!(desktop.view.nonlinear.current);

    // A mesma hipótese editada pelo painel invalida o resultado.
    desktop.view.nonlinear.command = law(300.0e6).to_string();
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise não linear física").click();
        harness.run();
        harness.get_by_label("Aplicar hipótese não linear").click();
        harness.run();
    }
    assert!(
        !desktop.view.is_error,
        "{} | {}",
        desktop.view.notice, desktop.view.nonlinear.message
    );
    assert!(
        !desktop.view.nonlinear.current,
        "{} | {} | revisão {}",
        desktop.view.notice,
        desktop.view.nonlinear.message,
        desktop.project.as_ref().unwrap().revision
    );
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise não linear física").click();
        harness.run();
        assert!(harness
            .query_by_label("Resultado obsoleto: uma lei, seção de fibras, mola, apoio, ação ou o modelo mudou depois do cálculo.")
            .is_some());
    }
}

/// PRU-026: compressão axial P (N) na ponta do balanço.
fn add_axial(host: &ProjectService, tip: Uuid, p: f64) {
    edit(
        host,
        host.read().unwrap().revision,
        json!({"edit":"add_nodal_action","action":{"name":"Compressão","application_node_id":tip,
        "force":{"values":[-p,0,0],"unit":"newton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
}

const SECOND_ORDER_BUTTON: &str = "Executar análise de segunda ordem";

/// Abre o painel, escolhe P-Δ com flambagem e 16 subelementos e,
/// opcionalmente, um desaprumo sem origem (que deve bloquear o pedido).
fn second_order_panel(desktop: &mut Desktop, sway_without_origin: bool, expected: &str) -> bool {
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 5000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Análise linear").click();
    harness.run();
    harness.get_by_label("P-Δ").click();
    harness.run();
    harness
        .get_by_label("Flambagem elástica (diagnóstico, nunca resistência)")
        .click();
    harness.run();
    let segments = "Subelementos por barra (vazio = 4)";
    harness.get_by_label(segments).click();
    harness.run();
    harness.get_by_label(segments).type_text("16");
    harness.run();
    if sway_without_origin {
        let sway = "Desaprumo global (rad, vazio = nenhum)";
        harness.get_by_label(sway).click();
        harness.run();
        harness.get_by_label(sway).type_text("0,005");
        harness.run();
        // Sem origem e justificativa o botão não aparece.
        let blocked = harness.query_by_label(SECOND_ORDER_BUTTON).is_none()
            && harness
                .query_by_label("Segunda ordem: subelementos de 1 a 200, incrementos de 1 a 1000 e desaprumo numérico não nulo com origem e justificativa.")
                .is_some();
        return blocked;
    }
    harness.get_by_label(SECOND_ORDER_BUTTON).click();
    harness.step();
    let deadline = Instant::now() + Duration::from_secs(60);
    while harness.query_by_label(expected).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        harness.step();
    }
    harness.query_by_label(expected).is_some() && harness.query_by_label("Segunda ordem").is_some()
}

#[test]
fn second_order_buckling_and_instability_are_driven_by_real_widgets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("segunda.prumo");
    let (host, _, tip) = cantilever(&path);
    // Eixo fraco (0,4 x 0,2³/12) governa a flambagem; a carga transversal
    // flete no eixo forte (0,2 x 0,4³/12).
    let (e, l) = (200.0e9, 4.0);
    let (strong, weak) = (0.2 * 0.4_f64.powi(3) / 12.0, 0.4 * 0.2_f64.powi(3) / 12.0);
    let pcr = std::f64::consts::PI.powi(2) * e * weak / (4.0 * l * l);
    let p = 0.5 * pcr;
    add_axial(&host, tip, p);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    assert!(second_order_panel(&mut desktop, true, ""));
    assert!(desktop.view.analysis.report.is_none(), "nada foi executado");

    let mut desktop = Desktop::new(path.clone());
    let solved = second_order_panel(
        &mut desktop,
        false,
        "Resolvido. Confira equilíbrio, condicionamento e diagnósticos.",
    );
    assert!(solved, "{}", desktop.view.notice);
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["options"]["second_order"]["formulation"], "p_delta");
    // Fórmula fechada: Δ = H (tan kL − kL)/(P k), H = 10 kN no eixo forte.
    let k = (p / (e * strong)).sqrt();
    let exact = 10.0e3 * ((k * l).tan() - k * l) / (p * k);
    let uz = report["result"]["cases"][0]["displacements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["node"] == tip.to_string())
        .unwrap()["translation_m"][2]
        .as_f64()
        .unwrap();
    assert!((-uz - exact).abs() <= 1.0e-4 * exact, "{uz} {exact}");
    let lambda = report["result"]["nonlinear"]["cases"][0]["buckling"]["modes"][0]["load_factor"]
        .as_f64()
        .unwrap();
    assert!((lambda - 2.0).abs() <= 2.0e-4, "{lambda}");
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 5000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        assert!(
            harness
                .query_by_label(&format!(
                    "  modo 1: fator crítico λ = {lambda:.4} (multiplicidade 1)"
                ))
                .is_some()
        );
    }

    // Acima da carga crítica: instável, nenhum resultado aceito.
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    add_axial(&host, tip, 0.6 * pcr);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    let unstable = second_order_panel(
        &mut desktop,
        false,
        "Instável: carga acima da crítica elástica ou perda de estabilidade no caminho. Nenhum resultado foi aceito.",
    );
    assert!(unstable, "{}", desktop.view.notice);
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "unstable");
    assert!(report["result"]["cases"].as_array().unwrap().is_empty());
}

/// Revisão da PRU-026 (M4): um relatório bloqueado nunca é mostrado como
/// resultado, mesmo que traga um caso convergido com valores preenchidos.
#[test]
fn blocked_second_order_report_shows_no_values() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bloqueada.prumo");
    let (host, _, tip) = cantilever(&path);
    let (e, l) = (200.0e9, 4.0);
    let weak = 0.4 * 0.2_f64.powi(3) / 12.0;
    let pcr = std::f64::consts::PI.powi(2) * e * weak / (4.0 * l * l);
    add_axial(&host, tip, 0.5 * pcr);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    assert!(second_order_panel(
        &mut desktop,
        false,
        "Resolvido. Confira equilíbrio, condicionamento e diagnósticos."
    ));
    let report = desktop.view.analysis.report.clone().unwrap();
    let case = &report["result"]["nonlinear"]["cases"][0];
    let amplification = format!(
        "Amplificação da maior translação: {:.4}",
        case["amplification"].as_f64().unwrap()
    );
    let visible = |desktop: &mut Desktop, label: &str| {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 5000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        harness.query_by_label(label).is_some()
    };
    assert!(visible(&mut desktop, &amplification));
    // O mesmo relatório com estado bloqueado (como se outro caso fosse instável).
    let mut forged = report.clone();
    forged["status"] = json!("unstable");
    forged["result"]["status"] = json!("unstable");
    desktop.view.analysis.report = Some(forged);
    assert!(!visible(&mut desktop, &amplification));
    assert!(visible(
        &mut desktop,
        "Análise bloqueada: nenhum valor de segunda ordem é resultado; só o diagnóstico é mostrado."
    ));
}

const MODAL_BUTTON: &str = "Executar análise modal";
const MODAL_ERROR: &str = "Análise modal: 1 a 100 modos, 1 a 200 subelementos, ao menos uma direção, razão mínima em (0, 1] com origem e justificativa, e fator das ações em (0, 1] com origem e justificativa. O Prumo não fornece critério nem fator normativo.";

fn type_into(harness: &mut Harness<'_>, label: &str, text: &str) {
    harness.get_by_label(label).click();
    harness.run();
    harness.get_by_label(label).type_text(text);
    harness.run();
}

/// Abre o painel e pede 2 modos consistentes com 16 subelementos e critério
/// de participação em Y; sem origem do critério o pedido fica bloqueado.
fn modal_panel(desktop: &mut Desktop, with_origin: bool, expected: &str) -> bool {
    modal_panel_with(desktop, with_origin, expected, None)
}

/// Como [`modal_panel`], com iterações e uma massa nodal (nó, kg) pelos
/// widgets reais (PRU-028, M3).
fn modal_panel_with(
    desktop: &mut Desktop,
    with_origin: bool,
    expected: &str,
    extra: Option<(&str, &str, &str)>,
) -> bool {
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 5000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Análise linear").click();
    harness.run();
    harness.get_by_label("Calcular modos próprios").click();
    harness.run();
    type_into(&mut harness, "Modos (vazio = 6)", "2");
    type_into(&mut harness, "Subelementos por barra (vazio = 4)", "16");
    harness.get_by_label("Direção Y").click();
    harness.run();
    type_into(&mut harness, "Razão mínima de massa efetiva (0 a 1)", "0,6");
    if let Some((iterations, node, kg)) = extra {
        type_into(&mut harness, "Iterações (vazio = 300)", iterations);
        type_into(
            &mut harness,
            "Massas nodais (nó: kg, separadas por ponto e vírgula)",
            &format!("{node}: {kg}"),
        );
        type_into(
            &mut harness,
            "Origem das massas nodais",
            "Equipamento do ensaio",
        );
        type_into(
            &mut harness,
            "Justificativa das massas nodais",
            "Massa declarada no ensaio.",
        );
    }
    if !with_origin {
        return harness.query_by_label(MODAL_BUTTON).is_none()
            && harness.query_by_label(MODAL_ERROR).is_some();
    }
    type_into(&mut harness, "Origem do critério", "Critério do ensaio");
    type_into(
        &mut harness,
        "Justificativa do critério",
        "Valor declarado, não normativo.",
    );
    harness.get_by_label(MODAL_BUTTON).click();
    harness.step();
    let deadline = Instant::now() + Duration::from_secs(60);
    while harness.query_by_label(expected).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        harness.step();
    }
    harness.query_by_label(expected).is_some() && harness.query_by_label("Análise modal").is_some()
}

/// PRU-028: modos do balanço pelo painel, com os mesmos números do serviço,
/// e nenhum valor mostrado quando o relatório modal está bloqueado.
#[test]
fn modal_panel_shows_modes_and_blocked_reports_show_no_values() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("modal.prumo");
    let (host, _, _) = cantilever(&path);
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    assert!(modal_panel(&mut desktop, false, ""));
    assert!(desktop.view.analysis.report.is_none(), "nada foi executado");

    let mut desktop = Desktop::new(path.clone());
    assert!(
        modal_panel(
            &mut desktop,
            true,
            "Resolvido. Confira equilíbrio, condicionamento e diagnósticos."
        ),
        "{}",
        desktop.view.notice
    );
    let report = desktop.view.analysis.report.clone().unwrap();
    let modal = &report["result"]["modal"];
    assert_eq!(modal["state"], "converged", "{modal}");
    assert_eq!(report["options"]["modal"]["mass_matrix"], "consistent");
    // Euler-Bernoulli, eixo fraco: ω₁ = β₁² √(EI/(ρA)) / L².
    let (e, l, rho, area) = (200.0e9, 4.0, 7850.0, 0.08);
    let weak = 0.4 * 0.2_f64.powi(3) / 12.0;
    let beta: f64 = 1.875_104_068_711_961;
    let exact = beta * beta / (l * l) * (e * weak / (rho * area)).sqrt();
    let mode = &modal["modes"][0];
    let w = mode["angular_frequency_rad_per_s"].as_f64().unwrap();
    assert!((w - exact).abs() <= 1.0e-5 * exact, "{w} {exact}");
    let line = format!(
        "Modo 1: f = {:.4} Hz, T = {:.4} s, ω = {:.4} rad/s (multiplicidade 1) | participação acumulada X {:.1}%, Y {:.1}%, Z {:.1}%",
        mode["frequency_hz"].as_f64().unwrap(),
        mode["period_s"].as_f64().unwrap(),
        w,
        100.0 * mode["cumulative_ratio"][0].as_f64().unwrap(),
        100.0 * mode["cumulative_ratio"][1].as_f64().unwrap(),
        100.0 * mode["cumulative_ratio"][2].as_f64().unwrap(),
    );
    let visible = |desktop: &mut Desktop, label: &str| {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 5000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        harness.query_by_label(label).is_some()
    };
    assert!(visible(&mut desktop, &line), "{line}");
    // O mesmo relatório com o estado modal bloqueado: nenhum valor.
    let mut forged = report.clone();
    forged["result"]["modal"]["state"] = json!("not_converged");
    desktop.view.analysis.report = Some(forged);
    assert!(!visible(&mut desktop, &line));
    assert!(visible(
        &mut desktop,
        "Análise modal bloqueada (não convergiu): nenhuma frequência, modo ou participação é resultado; veja os diagnósticos."
    ));
    // E com a análise inteira bloqueada, também nenhum valor.
    let mut forged = report.clone();
    forged["status"] = json!("refused");
    forged["result"]["status"] = json!("refused");
    desktop.view.analysis.report = Some(forged);
    assert!(!visible(&mut desktop, &line));
}

const LIVE_LABEL: &str = "Sobrecarga nas lajes horizontais (kPa, vazio = nenhuma)";
const TRACE_LABEL: &str = "Rastrear ações (identificadores separados por vírgula)";

/// PRU-025: peso próprio e rastreio pelos widgets reais, livro de balanço
/// exibido, mesmo serviço do MCP.
#[test]
fn ledger_panel_shows_self_weight_and_the_traced_path() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ledger.prumo");
    let (host, _, _) = cantilever(&path);
    let action = host.read().unwrap().model.actions[0].id;
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 6000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        // Sobrecarga sem superfície analítica: recusa no painel, sem botão.
        harness.get_by_label(LIVE_LABEL).click();
        harness.run();
        harness.get_by_label(LIVE_LABEL).type_text("2");
        harness.run();
        assert!(
            harness
                .query_by_label("Não há laje analítica horizontal para receber a sobrecarga.")
                .is_some()
        );
        assert!(harness.query_by_label("Executar análise linear").is_none());
        harness.key_press(eframe::egui::Key::Backspace);
        harness.run();
        harness
            .get_by_label(
                "Peso próprio automático (densidade do material do projeto, g = 9,80665 m/s²)",
            )
            .click();
        harness.run();
        harness.get_by_label(TRACE_LABEL).click();
        harness.run();
        harness
            .get_by_label(TRACE_LABEL)
            .type_text(&action.to_string());
        harness.run();
        harness.get_by_label("Executar análise linear").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(60);
        while harness
            .query_by_label("Livro de balanço de cargas")
            .is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        harness.get_by_label("Livro de balanço de cargas").click();
        harness.run();
        assert!(
            harness
                .query_by_label(
                    "Balanço fechado em todos os casos com carga, pavimentos e componentes dentro da tolerância."
                )
                .is_some()
        );
        assert!(
            harness
                .query_by_label_contains(&format!("Caminho de {action}: Viga -> apoios"))
                .is_some()
        );
    }
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved", "{report}");
    let ledger = &report["load_balance"];
    let pp = ledger["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["case"] == "peso_proprio")
        .unwrap();
    let expected = 7850.0 * 9.80665 * 0.2 * 0.4 * 4.0;
    let fz = pp["applied_force_n"][2].as_f64().unwrap();
    assert!((fz + expected).abs() <= 1e-9 * expected, "{fz}");
    assert_eq!(report["options"]["loads"]["trace"][0], action.to_string());
}

const TRIBUTARY_LABEL: &str = "Lajes por área tributária (nomes separados por vírgula)";
const EXTRA_LABEL: &str = "Ações adicionais (JSON do contrato loads: line_loads, point_loads, wall_loads, area_loads com region)";

/// Laje 4 × 6 m ("Laje T") sobre quatro vigas de borda na cota 3 m, cantos
/// com translações presas. Devolve (serviço, laje, primeira viga analítica).
fn ring_slab(path: &Path) -> (ProjectService, Uuid, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Laje tributária", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":{"name":"Concreto","family":"concrete",
        "elastic_modulus":{"value":30.0,"unit":"gigapascal"},
        "density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material_id = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let mut project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Viga",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
            "revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,
        "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.3,"height_m":0.3}}}}),
    );
    let pts = [[0.0, 0.0], [4.0, 0.0], [4.0, 6.0], [0.0, 6.0]];
    let mut beams = Vec::new();
    let mut corners: Vec<Uuid> = Vec::new();
    for k in 0..4 {
        let a = pts[k];
        let b = pts[(k + 1) % 4];
        let coords = |p: [f64; 2]| json!({"point":"coordinates","position":{"values":[p[0],p[1],3.0],"unit":"metre"}});
        let node = |id: Uuid| json!({"point":"node","node_id":id});
        let (start, start_link) = if k == 0 {
            (coords(a), Value::Null)
        } else {
            (node(corners[k]), json!(corners[k]))
        };
        let (end, end_link) = if k == 3 {
            (node(corners[0]), json!(corners[0]))
        } else {
            (coords(b), Value::Null)
        };
        let id = Uuid::new_v4();
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("V{}", k + 1),"kind":"beam","path":{"kind":"straight","start":start,"end":end},
            "material_id":material_id,"sections":[{"fraction":0,"section_id":section}],
            "variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
            "connections":[start_link,end_link]}}}),
        );
        let m = project.model.analytical_members.last().unwrap();
        if k == 0 {
            corners.push(m.start_node_id);
        }
        if k < 3 {
            corners.push(m.end_node_id);
        }
        beams.push((id, m.id));
    }
    for node in &corners {
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Canto {node}"),"node_id":node,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"free"},{"kind":"free"},{"kind":"free"}],
            "template":"custom","justification":"Canto de ensaio."}}}),
        );
    }
    let surface = json!({"name":"Laje T","role":"analytical_source","material_id":material_id,
        "frame":{"origin_m":[0.0,0.0,3.0],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":pts.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":0.1,"regions":[],"supports":[],
        "edge_conditions":beams.iter().enumerate().map(|(k, (o, _))| json!({"edge":k,"behavior":{"kind":"candidate_support","object_id":o}})).collect::<Vec<_>>()});
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let slab = project
        .objects
        .iter()
        .find(|o| o.name == "Laje T")
        .unwrap()
        .id;
    (host, slab, beams[0].1)
}

/// A3 na interface: a sobrecarga do painel vai só às lajes horizontais; a
/// parede analítica vertical não recebe pressão vertical.
#[test]
fn live_load_control_targets_only_horizontal_slabs() {
    let directory = tempfile::tempdir().unwrap();
    let (host, slab, _) = ring_slab(&directory.path().join("sobrecarga.prumo"));
    let project = host.read().unwrap();
    let material_id = project.model.materials[0].id;
    let wall = json!({"name":"Parede","role":"analytical_source","material_id":material_id,
        "frame":{"origin_m":[0.0,0.0,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]},"kind":{"kind":"panel"},
        "outline":[{"x_m":0.5,"y_m":0.5},{"x_m":3.5,"y_m":0.5},{"x_m":3.5,"y_m":2.5},{"x_m":0.5,"y_m":2.5}],
        "openings":[],"thickness_m":0.15,"regions":[],"supports":[],"edge_conditions":[]});
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":wall}}),
    );
    let loads = prumo_ui::analysis::loads_request(&project, false, "2", "", "", "").unwrap();
    let area = loads["area_loads"].as_array().unwrap();
    assert_eq!(area.len(), 1, "{loads}");
    assert_eq!(area[0]["surface_id"], slab.to_string());
}

/// M7: o painel envia cargas de linha e pontuais (JSON do contrato) e lajes
/// tributárias pelo mesmo serviço que o MCP; o livro fecha com os valores à
/// mão.
#[test]
fn panel_sends_line_point_and_tributary_loads_through_the_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("paridade.prumo");
    let (host, slab, beam) = ring_slab(&path);
    drop(host);
    let extra = json!({
        "line_loads":[{"id":"linha","case_id":"extra","target":{"member":{"member_id":beam,"start_m":0.5,"end_m":2.5}},
            "start_n_per_m":[0,0,-1000],"end_n_per_m":[0,0,-1000]}],
        "point_loads":[{"id":"ponto","case_id":"extra","target":{"surface":{"surface_id":slab,"point":{"x_m":1.0,"y_m":1.0}}},
            "force_n":[0,0,-3000]}]
    })
    .to_string();
    let mut desktop = Desktop::new(path.clone());
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 6000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Análise linear").click();
        harness.run();
        for (label, text) in [
            (TRIBUTARY_LABEL, "Laje T"),
            (LIVE_LABEL, "2"),
            (EXTRA_LABEL, extra.as_str()),
            (TRACE_LABEL, "ponto"),
        ] {
            harness.get_by_label(label).click();
            harness.run();
            harness.get_by_label(label).type_text(text);
            harness.run();
        }
        harness.get_by_label("Executar análise linear").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(60);
        while harness
            .query_by_label("Livro de balanço de cargas")
            .is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        assert!(
            harness
                .query_by_label("Livro de balanço de cargas")
                .is_some()
        );
    }
    let report = desktop.view.analysis.report.clone().unwrap();
    assert_eq!(report["status"], "solved", "{report}");
    let ledger = &report["load_balance"];
    assert_eq!(ledger["status"], "closed", "{ledger}");
    assert_eq!(ledger["tributary"][0]["surface_id"], slab.to_string());
    let case = |id: &str| {
        ledger["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["case"] == id)
            .unwrap()
            .clone()
    };
    let fz = |c: &Value| c["applied_force_n"][2].as_f64().unwrap();
    // Linha 1 kN/m em 2 m + ponto 3 kN; sobrecarga 2 kPa × 24 m².
    assert!((fz(&case("extra")) + 5000.0).abs() <= 1e-6 * 5000.0);
    assert!((fz(&case("sobrecarga")) + 48_000.0).abs() <= 1e-6 * 48_000.0);
    assert_eq!(ledger["traces"][0]["load_id"], "ponto");
    assert_eq!(ledger["traces"][0]["closed"], true);
}

/// M3 e B1: massas nodais e iterações pelo painel, no mesmo serviço do MCP,
/// e o livro-razão exibido com natureza, fator e origem de cada massa.
#[test]
fn modal_panel_drives_nodal_masses_and_iterations_through_the_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("modal-massas.prumo");
    let (host, _, tip) = cantilever(&path);
    let tip_name = host
        .read()
        .unwrap()
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.id == tip)
        .unwrap()
        .name
        .clone();
    drop(host);
    let mut desktop = Desktop::new(path.clone());
    assert!(
        modal_panel_with(
            &mut desktop,
            true,
            "Resolvido. Confira equilíbrio, condicionamento e diagnósticos.",
            Some(("50", &tip_name, "500")),
        ),
        "{}",
        desktop.view.notice
    );
    let report = desktop.view.analysis.report.clone().unwrap();
    let options = &report["options"]["modal"];
    assert_eq!(options["max_iterations"], 50, "{options}");
    assert_eq!(options["nodal_masses"][0]["node_id"], tip.to_string());
    assert_eq!(
        options["nodal_masses"][0]["translational_kg"],
        json!([500.0, 500.0, 500.0])
    );
    let modal = &report["result"]["modal"];
    assert_eq!(modal["state"], "converged", "{modal}");
    let all = modal["mass"]["sources"].as_array().unwrap();
    let by_kind = |kind: &str| all.iter().find(|s| s["kind"] == kind).unwrap().clone();
    let sources = [by_kind("load_case"), by_kind("nodal")];
    assert_eq!(sources[0]["nature"], "self_weight");
    assert_eq!(sources[1]["mass_kg"], json!([500.0, 500.0, 500.0]));
    // O mesmo pedido pelo serviço (o mesmo do MCP) dá o mesmo resultado.
    let request: prumo_app::LinearAnalysisOptions =
        serde_json::from_value(report["options"].clone()).unwrap();
    let service = ProjectService::open_scoped(
        &path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "mcp",
    )
    .unwrap();
    let direct = service
        .run_linear_analysis(
            service.read().unwrap().revision,
            request,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        *modal,
        serde_json::to_value(&direct.result.as_ref().unwrap().modal).unwrap()
    );
    // Livro-razão no painel com natureza e fator da massa própria.
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 5000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Análise linear").click();
    harness.run();
    harness.get_by_label("Origens de massa").click();
    harness.run();
    let mass = sources[0]["mass_kg"][0].as_f64().unwrap();
    let line = format!(
        "massa_propria (load_case, case:peso_proprio, natureza peso próprio, fator 1): X {mass:.4e}, Y {mass:.4e}, Z {mass:.4e} kg | fonte: {} | {}",
        sources[0]["source"].as_str().unwrap(),
        sources[0]["justification"].as_str().unwrap()
    );
    assert!(harness.query_by_label(&line).is_some(), "{line}");
}

/// PRU-029: o painel modal pede o espectro pelo mesmo serviço e mostra que o
/// envelope não é simultâneo.
#[test]
fn modal_panel_runs_the_dynamic_response_through_the_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dinamica.prumo");
    let (host, _, _) = cantilever(&path);
    drop(host);
    let mut desktop = Desktop::new(path);
    let origin = json!({"source":"Ensaio","justification":"Valor do teste."});
    desktop.view.analysis.dynamic = json!({"damping":{"uniform":{"ratio":0.05,"origin":origin}},
        "spectra":[{"id":"espectro","spectra":[{"direction":"y","points":[[0.0, 2.0],[10.0, 2.0]]}],
            "modal_combination":"cqc","directional_combination":"srss","origin":origin}]})
    .to_string();
    assert!(modal_panel(&mut desktop, true, "Resposta dinâmica"));
    let report = desktop.view.analysis.report.clone().unwrap();
    let dynamic = &report["result"]["dynamic"];
    let modes = report["result"]["modal"]["modes"].as_array().unwrap();
    // Sa constante: força de cada modo = massa efetiva × 2 m/s².
    for (m, s) in modes
        .iter()
        .zip(dynamic["spectra"][0]["modes"].as_array().unwrap())
    {
        let expected = 2.0 * m["effective_mass_kg"][1].as_f64().unwrap();
        assert!((s["base_shear_n"].as_f64().unwrap() - expected).abs() <= 1e-9 * expected.max(1.0));
    }
    assert_eq!(dynamic["spectra"][0]["concurrent"], false);
}

/// PRU-031 e PRU-032 pelo painel: cadastro, motivo de bloqueio visível,
/// combinação com o processo real e obsolescência ao retirar uma ação.
#[test]
fn design_panel_registers_combines_and_marks_a_changed_basis() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bases.prumo");
    let (host, _, _) = cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let nodal: Vec<_> = project
        .model
        .actions
        .iter()
        .map(|a| json!({"nodal_action":{"action_id":a.id}}))
        .collect();
    drop(host);
    let mut desktop = Desktop::new(path);
    let c = |v: f64| json!({"value":v,"reference":{"norm":"Norma fictícia","edition":"ensaio","item":"tabela 0","condition":"teste","informed_by":"teste"}});
    let action = |name: &str, status: serde_json::Value, loads: serde_json::Value| {
        json!({"name":name,"category":"occupancy","variability":"variable","duration":"short",
        "origin":{"source":"Ensaio","justification":"Teste."},"status":status,"loads":loads})
    };
    let confirmed = json!({"confirmed":{"responsible":"Eng. Ensaio"}});
    let load = json!([{"member_line":{"member_id":member,"start_m":0.0,"end_m":4.0,"start_n_per_m":[0,0,-1000.0],"end_n_per_m":[0,0,-1000.0]}}]);
    let live = Uuid::new_v4();
    let apply = |desktop: &mut Desktop, command: serde_json::Value| {
        desktop.view.design.command = command.to_string();
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Bases de cálculo").click();
        harness.run();
        harness.get_by_label("Aplicar às bases de cálculo").click();
        harness.run();
        drop(harness);
        assert!(
            !desktop.view.is_error,
            "{} | {}",
            desktop.view.notice, desktop.view.design.message
        );
    };
    apply(
        &mut desktop,
        json!({"operation":"put_action","id":Uuid::new_v4(),"action":action("Nodais", confirmed.clone(), json!(nodal))}),
    );
    apply(
        &mut desktop,
        json!({"operation":"put_action","id":live,"action":action("Uso", json!({"suggested":{}}), load.clone())}),
    );
    apply(
        &mut desktop,
        json!({"operation":"put_rule","id":Uuid::new_v4(),"rule":{"name":"soma","kind":"service_rare","permanent_grouping":"together",
            "permanent":[],"variable":[{"category":"occupancy","leading":[c(1.0)],"companion":[c(0.5)]}]}}),
    );
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 4000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Bases de cálculo").click();
        harness.run();
        assert!(harness.query_by_label("sugestão, não confirmada").is_some());
        assert!(
            harness
                .query_all_by_label_contains("action_not_confirmed")
                .next()
                .is_some()
        );
    }
    apply(
        &mut desktop,
        json!({"operation":"put_action","id":live,"action":action("Uso", confirmed, load)}),
    );
    {
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 5000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Bases de cálculo").click();
        harness.run();
        assert!(
            harness
                .query_by_label("Ações completas para análise.")
                .is_some()
        );
        harness.get_by_label("Executar análise das bases").click();
        harness.step();
        let expected = "Análise das bases concluída. Confira hipóteses, coeficientes e limites.";
        let deadline = Instant::now() + Duration::from_secs(25);
        while harness.query_by_label(expected).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        assert!(harness.query_by_label(expected).is_some());
        harness.get_by_label("Coeficientes de soma").click();
        harness.run();
        assert!(
            harness
                .query_all_by_label_contains("Norma fictícia ensaio, tabela 0")
                .next()
                .is_some()
        );
    }
    assert!(!desktop.view.is_error, "{}", desktop.view.notice);
    assert!(desktop.view.design.current);
    let report = desktop.view.design.report.clone().unwrap();
    assert_eq!(report["engineering_release"], false);
    apply(&mut desktop, json!({"operation":"remove","id":live}));
    assert!(!desktop.view.design.current);
}

/// PRU-036 a PRU-045 pelo painel: verificação cadastrada e executada, com
/// estado, limite e item visíveis; resultado explorado e trocado sem deixar
/// legenda anterior.
#[test]
fn results_panel_shows_checks_and_clears_the_previous_view() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("resultados.prumo");
    let (host, _, _) = cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let mut loads: Vec<_> = project
        .model
        .actions
        .iter()
        .map(|a| json!({"nodal_action":{"action_id":a.id}}))
        .collect();
    loads.push(json!({"member_line":{"member_id":member,"start_m":0.0,"end_m":4.0,"start_n_per_m":[0,0,-1000.0],"end_n_per_m":[0,0,-1000.0]}}));
    let c = |v: f64| json!({"value":v,"reference":{"norm":"Norma fictícia","edition":"ensaio","item":"tabela 0","condition":"teste","informed_by":"teste"}});
    let origin = json!({"source":"Ensaio","justification":"Teste."});
    let live = Uuid::new_v4();
    for command in [
        json!({"operation":"put_action","id":live,"action":{"name":"Uso","category":"occupancy","variability":"variable","duration":"short","origin":origin,"status":{"confirmed":{"responsible":"Eng. Ensaio"}},"loads":loads}}),
        json!({"operation":"put_rule","id":Uuid::new_v4(),"rule":{"name":"soma","kind":"service_rare","permanent_grouping":"together","permanent":[],"variable":[{"category":"occupancy","leading":[c(1.0)],"companion":[c(0.5)]}]}}),
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Flecha da ponta","kind":{"deflection":{"member_ids":[member],"support":"start_only","combination_kind":"service_rare","steps":[{"name":"única","time_days":0.0,"loads":[{"action_id":live,"factor":c(1.0),"sustained":true}]}],"end_time_days":1.0,"limits":[{"purpose":"aparência","kind":"total","span_ratio":c(1.0)}]}}}}),
    ] {
        let revision = host.read().unwrap().revision;
        edit(
            &host,
            revision,
            json!({"edit":"edit_design_basis","command":command}),
        );
    }
    drop(host);
    let mut desktop = Desktop::new(path);
    let run = |desktop: &mut Desktop, request: serde_json::Value, expected: &str| {
        desktop.view.design.request = request.to_string();
        let mut harness = Harness::builder()
            .with_size(eframe::egui::vec2(1400.0, 6000.0))
            .build_ui(|ui| desktop.render(ui));
        harness.get_by_label("Bases de cálculo").click();
        harness.run();
        harness.get_by_label("Executar análise das bases").click();
        harness.step();
        let deadline = Instant::now() + Duration::from_secs(25);
        while harness
            .query_all_by_label_contains(expected)
            .next()
            .is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        assert!(
            harness
                .query_all_by_label_contains(expected)
                .next()
                .is_some(),
            "{expected}"
        );
        if expected.starts_with("Flecha") {
            harness
                .get_by_label("Verificações de Flecha da ponta")
                .click();
            harness.run();
            for text in [
                "flecha total: aparência | calculado e atende",
                "Norma fictícia ensaio, tabela 0",
                "O conjunto não aprova o projeto",
            ] {
                assert!(
                    harness.query_all_by_label_contains(text).next().is_some(),
                    "{text}"
                );
            }
        }
    };
    run(
        &mut desktop,
        json!({"checks":{}}),
        "Flecha da ponta: calculado e atende",
    );
    run(&mut desktop, json!({"combinations":{}}), "Regra soma: ");
    assert!(desktop.view.results.view.is_none());
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 6000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Resultados").click();
    harness.run();
    harness.get_by_label("Mostrar combinações").click();
    harness.run();
    for text in [
        "Resultado atual, da revisão",
        "My: de",
        "Deformada ampliada",
        "O nó",
        "flecha total: aparência",
        "emission_blocked",
    ] {
        assert!(
            harness.query_all_by_label_contains(text).next().is_some(),
            "{text}"
        );
    }
    drop(harness);
    let first = desktop.view.results.view.clone().unwrap();
    // Outra componente: a legenda anterior some antes de chegar a nova.
    let mut actions = Vec::new();
    let mut next = desktop.view.results.selection.clone();
    next.component = "vz";
    desktop.view.results.choose(next, &mut actions);
    assert!(desktop.view.results.view.is_none() && actions.len() == 1);
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1400.0, 6000.0))
        .build_ui(|ui| desktop.render(ui));
    harness.get_by_label("Resultados").click();
    harness.run();
    harness.get_by_label("Mostrar combinações").click();
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("Vz: de")
            .next()
            .is_some()
    );
    assert!(
        harness
            .query_all_by_label_contains("My: de")
            .next()
            .is_none()
    );
    // Sem etapas calculadas: mensagem, e nada da vista anterior.
    harness.get_by_label("Mostrar etapas").click();
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("Vz: de")
            .next()
            .is_none()
    );
    assert!(
        harness
            .query_all_by_label_contains("Não há resultado calculado")
            .next()
            .is_some()
    );
    drop(harness);
    assert_eq!(first["legend"]["component"], "my");
}
