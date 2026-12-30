//! PRU-019 by real widgets: starter model, batch preview and batch apply.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::model::*;
use prumo_domain::units::*;
use prumo_domain::{LengthUnit, framing, patterns};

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
fn setup(path: &std::path::Path) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "fixture").unwrap();
    let mut project = host
        .create("Casa por formulário", LengthUnit::Metre)
        .unwrap();
    for name in ["C25", "C30"] {
        project = host
            .edit_model(
                project.revision,
                ModelEdit::AddMaterial {
                    material: MaterialInput {
                        name: name.into(),
                        family: MaterialFamily::Concrete,
                        elastic_modulus: PressureInput {
                            value: 25.0,
                            unit: PressureUnit::Gigapascal,
                        },
                        density: DensityInput {
                            value: 2500.0,
                            unit: DensityUnit::KilogramPerCubicMetre,
                        },
                        poisson_ratio: 0.2,
                    },
                },
            )
            .unwrap();
    }
    host.edit_model(
        project.revision,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: serde_json::from_str("\"6f1c2b9e-1d2a-4c3b-9e8f-7a6b5c4d3e2f\"").unwrap(),
                revision: 1,
                name: "Seção 20x40".into(),
                source: CatalogSource {
                    publisher: "Fixture própria".into(),
                    reference: "Dimensões".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Fixture própria".into(),
                    original_record: None,
                },
                applicability: vec![],
                customization: None,
                payload: CatalogPayload::Section {
                    shape: SectionShape::Rectangle {
                        width_m: 0.2,
                        height_m: 0.4,
                    },
                },
            },
        },
    )
    .unwrap();
}

#[test]
fn starter_model_and_previewed_batch_edit_through_the_form() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("patterns.prumo");
    setup(&path);
    let mut ui = harness(path.clone());
    click(&mut ui, "Conjuntos, repetição e edição em lote");
    click(&mut ui, "Material do modelo");
    click(&mut ui, "C25");
    click(&mut ui, "Seção de pilares e vigas");
    click(&mut ui, "Seção 20x40");
    click(&mut ui, "Criar modelo de partida");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let bars: Vec<_> = project
        .objects
        .iter()
        .filter_map(|o| framing::metadata(o).unwrap())
        .collect();
    assert_eq!(bars.len(), 9 + 12, "casa 2x2: 9 pilares e 12 vigas");
    let record = &patterns::state(&project).unwrap().starters[0];
    // Hypotheses and undefined data are shown in the form.
    click(&mut ui, &format!("Partida {}", record.name));
    ui.get_by_label(&format!("• {}", record.undefined[0]))
        .scroll_to_me();

    click(&mut ui, "Nível das peças");
    click(&mut ui, "Pavimento 1");
    click(&mut ui, "Novo material");
    click(&mut ui, "C30");
    click(&mut ui, "Prever lote");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let preview = ui
        .state()
        .view
        .transactions
        .preview
        .clone()
        .expect("prévia do lote");
    assert!(
        preview.effects.len() >= 9 + 12 + 4,
        "pilares, vigas e lajes do nível: {}",
        preview.effects.len()
    );
    assert_eq!(
        ui.state().project.as_ref().unwrap().revision,
        project.revision,
        "prévia não grava"
    );
    click(&mut ui, "Aplicar lote");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let c30 = project
        .model
        .materials
        .iter()
        .find(|m| m.name == "C30")
        .unwrap()
        .id;
    assert!(
        project
            .objects
            .iter()
            .filter_map(|o| framing::metadata(o).unwrap())
            .all(|r| r.input.material_id == c30)
    );
}
