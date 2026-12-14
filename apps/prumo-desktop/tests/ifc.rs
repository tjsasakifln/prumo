//! PRU-018 by real widgets: the host reads the chosen file, the panel shows
//! losses and differences, imports the reference and promotes with preview.
//! The IFC file is Prumo's own fixture, not a file from a real generator.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::{LengthUnit, ifc_import, model::ModelEdit};
use serde_json::json;

const A: &str = include_str!("../../../crates/prumo-domain/fixtures/ifc/fixture-a-ifc2x3-mm.ifc");

fn click(ui: &mut Harness<'_, Desktop>, label: &str) {
    ui.get_by_label(label).scroll_to_me();
    ui.run();
    ui.get_by_label(label).click();
    ui.run();
}
fn text(ui: &mut Harness<'_, Desktop>, label: &str, value: &str) {
    ui.get_by_label(label).scroll_to_me();
    ui.run();
    ui.get_by_label(label).click();
    ui.run();
    ui.key_press_modifiers(
        eframe::egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        },
        eframe::egui::Key::A,
    );
    ui.run();
    ui.get_by_label(label).type_text(value);
    ui.run();
}
fn harness(path: std::path::PathBuf) -> Harness<'static, Desktop> {
    Harness::builder()
        .with_size(eframe::egui::vec2(1500., 7000.))
        .build_ui_state(
            |ui, desktop: &mut Desktop| desktop.render(ui),
            Desktop::new(path),
        )
}

#[test]
fn chosen_file_is_reported_imported_and_promoted_with_preview() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ifc.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "fixture").unwrap();
    let project = host
        .create("Importação por formulário", LengthUnit::Metre)
        .unwrap();
    let edit: ModelEdit = serde_json::from_value(json!({"edit":"add_material","material":{
        "name":"Concreto C30","family":"concrete","elastic_modulus":{"value":30,"unit":"gigapascal"},
        "density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}))
    .unwrap();
    host.edit_model(project.revision, edit).unwrap();
    let file = directory.path().join("modelo-a.ifc");
    std::fs::write(&file, A).unwrap();

    let mut ui = harness(path.clone());
    click(&mut ui, "Importação IFC e promoção");

    // A missing file is reported and nothing changes.
    let revision = ui.state().project.as_ref().unwrap().revision;
    text(
        &mut ui,
        "Arquivo IFC no computador",
        &directory.path().join("ausente.ifc").to_string_lossy(),
    );
    click(&mut ui, "Ler arquivo IFC");
    assert!(ui.state().view.is_error);
    assert_eq!(ui.state().project.as_ref().unwrap().revision, revision);

    text(
        &mut ui,
        "Arquivo IFC no computador",
        &file.to_string_lossy(),
    );
    click(&mut ui, "Ler arquivo IFC");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    assert!(
        ui.query_by_label_contains("Novos 13 | alterados 0 | removidos 0")
            .is_some()
    );
    click(&mut ui, "Perdas conhecidas e avisos");
    assert!(ui.query_by_label_contains("IFCCOLOURRGB ×1").is_some());
    click(&mut ui, "Importar como referência");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let state = ifc_import::state(&project).unwrap();
    assert_eq!(state.sources.len(), 1);
    assert_eq!(state.sources[0].name, "modelo-a.ifc");
    assert!(
        project.model.analytical_nodes.is_empty(),
        "referência não é modelo analítico"
    );

    // Installations and unknown types are listed but not offered for promotion.
    assert!(ui.query_by_label_contains("Tubo agua fria (").is_some());
    assert!(
        ui.query_by_label_contains("Promover IFCFLOWSEGMENT")
            .is_none()
    );

    let p1 = state.sources[0]
        .file
        .elements
        .iter()
        .find(|e| e.name.as_deref() == Some("P1"))
        .unwrap()
        .guid
        .clone();
    click(
        &mut ui,
        &format!("Promover IFCCOLUMN P1 ({}) como peça", p1.as_str()),
    );
    click(&mut ui, "Material da promoção");
    click(&mut ui, "Concreto C30");
    click(&mut ui, "Prévia da promoção");
    assert!(
        ui.state().view.ifc.preview.is_some(),
        "{}",
        ui.state().view.ifc.message
    );
    assert!(
        ui.query_by_label_contains("Prévia: 1 objeto(s), 2 nó(s), 1 barra(s), 1 seção(ões)")
            .is_some()
    );
    assert_eq!(
        ui.state().project.as_ref().unwrap().revision,
        project.revision,
        "prévia não grava"
    );
    click(&mut ui, "Aplicar promoção");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);

    // Reopen from disk: the promoted object keeps the source GUID.
    let reopened = ProjectService::open(&path, AccessMode::ReadOnly, "auditor")
        .unwrap()
        .read()
        .unwrap();
    let record = &ifc_import::state(&reopened).unwrap().sources[0].promotions[0];
    assert_eq!(record.guid, p1);
    assert_eq!(
        reopened.model.identities[&record.object_id]
            .ifc_guid
            .as_ref(),
        Some(&p1)
    );
    assert_eq!(reopened.model.analytical_members.len(), 1);
}
