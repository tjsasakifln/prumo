//! PRU-020 by real widgets: steps, impediments and justified confirmation.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::{LengthUnit, model::ModelEdit, review};
use serde_json::json;

fn click(ui: &mut Harness<'_, Desktop>, label: &str) {
    ui.get_by_label(label).scroll_to_me();
    ui.run();
    ui.get_by_label(label).click();
    ui.run();
}
fn harness(path: std::path::PathBuf) -> Harness<'static, Desktop> {
    Harness::builder()
        .with_size(eframe::egui::vec2(1500., 5200.))
        .build_ui_state(
            |ui, desktop: &mut Desktop| desktop.render(ui),
            Desktop::new(path),
        )
}
fn text(ui: &mut Harness<'_, Desktop>, label: &str, value: &str) {
    ui.get_by_label(label).scroll_to_me();
    ui.run();
    ui.get_by_label(label).click();
    ui.run();
    ui.get_by_label(label).type_text(value);
    ui.run();
}

#[test]
fn review_panel_shows_the_same_impediments_and_records_a_confirmation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("review.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "fixture").unwrap();
    let mut project = host
        .create("Revisão por formulário", LengthUnit::Metre)
        .unwrap();
    let edit: ModelEdit = serde_json::from_value(json!({"edit":"add_analytical_node","name":"N1","position":{"values":[0,0,3],"unit":"metre"}})).unwrap();
    project = host.edit_model(project.revision, edit).unwrap();
    let node = project.model.analytical_nodes[0].id;
    for name in ["Carga A", "Carga B"] {
        let edit: ModelEdit =
            serde_json::from_value(json!({"edit":"add_nodal_action","action":{"name":name,
            "application_node_id":node,"force":{"values":[0,0,-5],"unit":"kilonewton"},
            "couple":{"values":[0,0,0],"unit":"kilonewton_metre"},"frame":{"kind":"engineering"}}}))
            .unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
    }
    drop(host);
    let mut ui = harness(path.clone());
    click(&mut ui, "Revisão guiada do modelo");
    let report = review::report(ui.state().project.as_ref().unwrap()).unwrap();
    // Every finding of the shared report is visible in the panel.
    for finding in &report.findings {
        let severity = match finding.severity {
            review::Severity::Blocker => "Impedimento",
            review::Severity::Confirm => "Confirmar",
            review::Severity::Information => "Informação",
        };
        let label = format!("{severity} ({}): {}", finding.step.label(), finding.title);
        assert!(
            ui.query_by_label(&label).is_some(),
            "ausente na interface: {label}"
        );
    }
    assert!(ui.query_by_label("Emissão validada: impedida.").is_some());
    let duplicate = report
        .findings
        .iter()
        .find(|f| f.code == "duplicate_action")
        .unwrap();
    // Without justification nothing is written.
    click(&mut ui, &format!("Confirmar: {}", duplicate.title));
    assert_eq!(
        ui.state().project.as_ref().unwrap().revision,
        project.revision
    );
    text(
        &mut ui,
        "Justificativa da confirmação",
        "Dois equipamentos iguais no mesmo ponto.",
    );
    click(&mut ui, &format!("Confirmar: {}", duplicate.title));
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let after = review::report(ui.state().project.as_ref().unwrap()).unwrap();
    let confirmed = after
        .findings
        .iter()
        .find(|f| f.code == "duplicate_action")
        .unwrap();
    assert!(confirmed.acknowledgement.is_some());
    assert!(
        ui.query_by_label(&format!(
            "Confirmado ({}): {}",
            confirmed.step.label(),
            confirmed.title
        ))
        .is_some()
    );
}
