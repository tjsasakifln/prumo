//! PRU-016 by real widgets: templates, visible degrees, refusal and mechanism.
use egui_kittest::{Harness, kittest::Queryable};
use prumo_app::{AccessMode, ProjectService};
use prumo_desktop::Desktop;
use prumo_domain::{LengthUnit, mechanics, model::ModelEdit};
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
        .with_size(eframe::egui::vec2(1500., 5200.))
        .build_ui_state(
            |ui, desktop: &mut Desktop| desktop.render(ui),
            Desktop::new(path),
        )
}
fn setup(path: &std::path::Path) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "fixture").unwrap();
    let mut project = host
        .create("Pórtico por formulário", LengthUnit::Metre)
        .unwrap();
    let mut nodes = vec![];
    for (name, at) in [
        ("B1", [0., 0., 0.]),
        ("T1", [0., 0., 3.]),
        ("T2", [6., 0., 3.]),
    ] {
        let edit: ModelEdit = serde_json::from_value(json!({"edit":"add_analytical_node","name":name,"position":{"values":at,"unit":"metre"}})).unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
        nodes.push(project.model.analytical_nodes.last().unwrap().id);
    }
    for (name, a, b) in [("Pilar", 0, 1), ("Viga", 1, 2)] {
        let edit: ModelEdit = serde_json::from_value(json!({"edit":"add_analytical_member","name":name,"start_node_id":nodes[a],"end_node_id":nodes[b],"local_y":[0,1,0]})).unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
    }
}

#[test]
fn support_template_release_and_duplicate_hinge_are_visible_in_the_form() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mechanics.prumo");
    setup(&path);
    let mut ui = harness(path.clone());
    click(&mut ui, "Apoios, liberações e molas");
    click(&mut ui, "Nó do apoio");
    click(&mut ui, "B1");
    click(&mut ui, "Modelo engaste");
    text(&mut ui, "Nome do apoio", "Engaste B1");
    text(
        &mut ui,
        "Justificativa do apoio",
        "Bloco rígido sobre estacas.",
    );
    click(&mut ui, "Aplicar apoio");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let report = mechanics::analyse(&project).unwrap();
    assert_eq!(report.counts.restrained, 6);
    assert_eq!(
        ui.query_all_by_label("fixo").count(),
        6,
        "seis graus fixos visíveis"
    );

    // A rotational spring with a linear unit is impossible in the form: the unit
    // follows the degree. Zero stiffness is refused by the domain with location.
    click(&mut ui, "Apoio ry");
    click(&mut ui, "Mola");
    text(&mut ui, "Rigidez apoio ry (kN·m/rad)", "0");
    click(&mut ui, "Aplicar apoio");
    assert!(ui.state().view.is_error);
    assert!(
        ui.state().view.notice.contains("ry"),
        "{}",
        ui.state().view.notice
    );
    assert_eq!(
        ui.state().project.as_ref().unwrap().revision,
        project.revision
    );

    // Two hinges at T1 (column end and beam start) are diagnosed, not stabilised.
    for (member, end) in [
        ("Pilar", "Extremidade final"),
        ("Viga", "Extremidade inicial"),
    ] {
        click(&mut ui, "Barra liberada");
        click(&mut ui, member);
        click(&mut ui, end);
        text(&mut ui, "Justificativa da liberação", "Ligação articulada.");
        click(&mut ui, "Aplicar liberação");
        assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    }
    let project = ui.state().project.clone().unwrap();
    let report = mechanics::analyse(&project).unwrap();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "duplicate_hinge_mechanism")
    );
    let shown = report
        .diagnostics
        .iter()
        .find(|d| d.code == "duplicate_hinge_mechanism")
        .unwrap();
    assert!(
        ui.query_by_label(&format!(
            "Impedimento: {} {}",
            shown.message, shown.suggestion
        ))
        .is_some()
    );
    // Reopen: hypotheses persist with their justification.
    let reopened = ProjectService::open(&path, AccessMode::ReadOnly, "auditor")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(
        mechanics::state(&reopened).unwrap(),
        mechanics::state(&project).unwrap()
    );
}

/// PRU-024: diafragma pelo formulário real, gravado pelo serviço, listado e
/// retirado; a hipótese persiste ao reabrir o projeto.
#[test]
fn diaphragm_form_applies_lists_persists_and_removes_the_floor() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("diaphragm.prumo");
    setup(&path);
    let mut ui = harness(path.clone());
    click(&mut ui, "Apoios, liberações e molas");
    click(&mut ui, "Nó do apoio");
    click(&mut ui, "B1");
    click(&mut ui, "Modelo engaste");
    text(&mut ui, "Nome do apoio", "Engaste B1");
    text(&mut ui, "Justificativa do apoio", "Bloco rígido.");
    click(&mut ui, "Aplicar apoio");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    // Sem mestre: o formulário explica e nada é gravado.
    let before = ui.state().project.as_ref().unwrap().revision;
    click(&mut ui, "Aplicar diafragma");
    assert_eq!(ui.state().project.as_ref().unwrap().revision, before);
    assert!(
        ui.query_by_label("Selecione o nó mestre do diafragma.")
            .is_some()
    );
    click(&mut ui, "Rígido");
    text(&mut ui, "Nome do diafragma", "Piso 1");
    click(&mut ui, "Nó mestre do diafragma");
    click(&mut ui, "T1");
    text(
        &mut ui,
        "Justificativa do diafragma",
        "Laje maciça contínua sem aberturas.",
    );
    click(&mut ui, "Aplicar diafragma");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let project = ui.state().project.clone().unwrap();
    let state = mechanics::state(&project).unwrap();
    assert_eq!(state.diaphragms.len(), 1);
    let floor = &state.diaphragms[0].spec;
    assert_eq!(floor.kind, mechanics::DiaphragmKind::Rigid);
    // T2 é o único outro nó na cota do mestre.
    let t2 = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.name == "T2")
        .unwrap()
        .id;
    assert_eq!(floor.node_ids, vec![t2]);
    assert!(
        ui.query_by_label("Diafragma Piso 1 (rígido, 1 nós): Laje maciça contínua sem aberturas.")
            .is_some()
    );
    // Reaberto por outro processo: a hipótese persiste com a justificativa.
    let reopened = ProjectService::open(&path, AccessMode::ReadOnly, "auditor")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(mechanics::state(&reopened).unwrap().diaphragms.len(), 1);
    click(&mut ui, "Retirar diafragma Piso 1");
    let project = ui.state().project.clone().unwrap();
    assert!(mechanics::state(&project).unwrap().diaphragms.is_empty());
}

/// PRU-022: cabo pelo formulário real, com protensão em kN, gravado e retirado.
#[test]
fn one_way_member_form_stores_a_cable_and_removes_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cable.prumo");
    setup(&path);
    let mut ui = harness(path.clone());
    click(&mut ui, "Apoios, liberações e molas");
    click(&mut ui, "Aplicar barra de um só sentido");
    assert!(
        ui.query_by_label("Selecione a barra de um só sentido.")
            .is_some()
    );
    click(&mut ui, "Barra de um só sentido");
    click(&mut ui, "Viga");
    click(&mut ui, "Cabo protendido");
    text(&mut ui, "Protensão do cabo (kN)", "12.5");
    text(
        &mut ui,
        "Justificativa da barra de um só sentido",
        "Cabo de contraventamento.",
    );
    click(&mut ui, "Aplicar barra de um só sentido");
    assert!(!ui.state().view.is_error, "{}", ui.state().view.notice);
    let reopened = ProjectService::open(&path, AccessMode::ReadOnly, "auditor")
        .unwrap()
        .read()
        .unwrap();
    let state = mechanics::state(&reopened).unwrap();
    assert_eq!(state.one_way_members.len(), 1);
    assert_eq!(
        state.one_way_members[0].spec.behavior,
        mechanics::OneWayBehavior::Cable {
            pretension_n: 12_500.0
        }
    );
    assert!(
        ui.query_by_label("Viga: cabo protendido, 12.5 kN. Cabo de contraventamento.")
            .is_some()
    );
    click(&mut ui, "Retirar um só sentido Viga");
    let project = ui.state().project.clone().unwrap();
    assert!(
        mechanics::state(&project)
            .unwrap()
            .one_way_members
            .is_empty()
    );
}
