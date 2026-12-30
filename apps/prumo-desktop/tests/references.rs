//! PRU-017 by real widgets: the host reads the chosen local file, the panel
//! asks for the missing unit, toggles layers, checks the calibration and only
//! converts traces after the dimensional preview.
//!
//! The DXF below is a FIXTURE written by this test (plan in millimetres, no
//! $INSUNITS); expected values are derived by hand from its coordinates.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::identity::SourceOrigin;
use prumo_domain::references::{self, NativeUnits, ScaleBasis};
use prumo_domain::{LengthUnit, ModelState, model::ModelEdit};
use serde_json::json;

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
        .with_size(eframe::egui::vec2(1500., 6400.))
        .build_ui_state(
            |ui, desktop: &mut Desktop| desktop.render(ui),
            Desktop::new(path),
        )
}
fn setup(path: &std::path::Path) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "fixture").unwrap();
    let project = host
        .create("Planta de referência", LengthUnit::Metre)
        .unwrap();
    let edit: ModelEdit = serde_json::from_value(json!({"edit":"add_material","material":{"name":"Concreto fixture","family":"concrete","elastic_modulus":{"value":25,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}})).unwrap();
    let project = host.edit_model(project.revision, edit).unwrap();
    let edit: ModelEdit = serde_json::from_value(json!({"edit":"put_catalog_entry","entry":{"id":"5b0e3c1a-0017-4000-8000-000000000017","revision":1,"name":"Seção fixture 20x40","source":{"publisher":"Prumo ensaio","reference":"Dimensões da fixture","edition":"1","revision":"1","data_license":"Fixture original","original_record":null},"applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.2,"height_m":0.4}}}})).unwrap();
    host.edit_model(project.revision, edit).unwrap();
}
fn group(out: &mut String, code: i32, value: impl std::fmt::Display) {
    out.push_str(&format!("{code}\n{value}\n"));
}
/// FIXTURE: column 200x400 mm, two beam faces 200 mm apart, slab outline;
/// layer LAJE starts visible; no $INSUNITS in the header.
fn plan() -> String {
    let mut s = String::new();
    group(
        &mut s,
        999,
        "FIXTURE gerada pelo ensaio de interface PRU-017",
    );
    for (section, body) in [
        ("HEADER", String::new()),
        ("ENTITIES", {
            let mut e = String::new();
            let poly = |e: &mut String, layer: &str, points: &[[f64; 2]]| {
                group(e, 0, "LWPOLYLINE");
                group(e, 8, layer);
                group(e, 90, points.len());
                group(e, 70, 1);
                for p in points {
                    group(e, 10, p[0]);
                    group(e, 20, p[1]);
                }
            };
            poly(
                &mut e,
                "PILARES",
                &[[0., 0.], [200., 0.], [200., 400.], [0., 400.]],
            );
            for y in [50., 250.] {
                group(&mut e, 0, "LINE");
                group(&mut e, 8, "VIGAS");
                for (code, v) in [(10, 200.), (20, y), (11, 5000.), (21, y)] {
                    group(&mut e, code, v);
                }
            }
            poly(
                &mut e,
                "LAJE",
                &[[0., 0.], [5000., 0.], [5000., 4000.], [0., 4000.]],
            );
            e
        }),
    ] {
        group(&mut s, 0, "SECTION");
        group(&mut s, 2, section);
        s.push_str(&body);
        group(&mut s, 0, "ENDSEC");
    }
    group(&mut s, 0, "EOF");
    s
}

#[test]
fn host_file_import_unit_choice_layers_calibration_and_previewed_conversion() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("referencias.prumo");
    setup(&path);
    let drawing = directory.path().join("planta-fixture.dxf");
    std::fs::write(&drawing, plan()).unwrap();
    let mut ui = harness(path.clone());
    click(&mut ui, "Referências CAD, PDF e imagem");
    text(
        &mut ui,
        "Arquivo de referência no computador",
        drawing.to_str().unwrap(),
    );
    text(&mut ui, "Nome da referência", "planta");
    click(&mut ui, "Importar referência");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let id = references::overview(&project).unwrap()[0].reference_id;
    let inspection = references::inspect(&project, id).unwrap();
    assert!(matches!(inspection.native, NativeUnits::Missing { .. }));
    assert_eq!(
        inspection.metres_per_unit, None,
        "sem $INSUNITS a escala não é presumida"
    );
    assert!(project.objects.is_empty(), "importar não cria peças");

    click(&mut ui, "Referência selecionada");
    click(&mut ui, "planta (Dxf)");
    assert!(
        ui.query_all_by_label_contains("Escala desconhecida")
            .next()
            .is_some()
    );
    click(&mut ui, "Definir unidade do desenho");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let inspection = references::inspect(&project, id).unwrap();
    assert!(
        matches!(inspection.scale, ScaleBasis::ChosenUnit { .. }),
        "{:?}",
        inspection.scale
    );
    assert_eq!(inspection.metres_per_unit, Some([0.001, 0.001]));

    click(&mut ui, "Camada LAJE visível, 1 entidades");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let layer = references::inspect(&project, id)
        .unwrap()
        .layers
        .into_iter()
        .find(|l| l.name == "LAJE")
        .unwrap();
    assert!(!layer.visible);

    // Known distance: slab edge 0..5000 units must measure 5 m with mm.
    text(&mut ui, "Distância 1 B x", "5000");
    text(&mut ui, "Distância 1 real (com unidade)", "5 m");
    click(&mut ui, "Conferir calibração");
    assert!(
        ui.query_all_by_label_contains("Escala X 1.000000e-3")
            .next()
            .is_some()
    );

    click(&mut ui, "Material das peças convertidas");
    click(&mut ui, "Concreto fixture");
    click(&mut ui, "Seção das peças convertidas");
    click(&mut ui, "Seção fixture 20x40");
    text(&mut ui, "Pilares: índices dos contornos", "0");
    text(&mut ui, "Vigas: índices (pares separados por |)", "1,2");
    let before = ui.state().project.clone().unwrap();
    click(&mut ui, "Prévia da conversão");
    assert!(
        ui.query_all_by_label_contains("Prévia: 2 peça(s)")
            .next()
            .is_some()
    );
    // By hand: beam faces 50 and 250 mm apart = 0,2 m = section width.
    assert!(
        ui.query_all_by_label_contains("comprimento 4.8000 m")
            .next()
            .is_some()
    );
    assert_eq!(
        ui.state().project.as_ref().unwrap().revision,
        before.revision,
        "a prévia não altera o projeto"
    );
    assert!(ui.state().project.as_ref().unwrap().objects.is_empty());
    click(&mut ui, "Converter após prévia");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    assert_eq!(project.objects.len(), 2);
    for object in &project.objects {
        assert_eq!(object.state, ModelState::Modelled);
        assert!(
            matches!(&project.model.identities[&object.id].origin, SourceOrigin::Imported { system, .. } if system == references::REFERENCES_KEY)
        );
    }
    // Persisted through the same service used by CLI and MCP.
    let host = ProjectService::open(&path, AccessMode::ReadOnly, "fixture").unwrap();
    assert_eq!(host.read().unwrap().objects.len(), 2);
}
