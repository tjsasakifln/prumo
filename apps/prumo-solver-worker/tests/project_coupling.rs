//! PRU-024 no produto: diafragma e vínculos do domínio -> tradução -> worker
//! -> registro e invalidação. A contraprova do pavimento é o sistema 3×3
//! resolvido à mão (pilares como molas laterais 3EI/h³ e de torção GJ/h).
use nalgebra::{Matrix3, Vector3};
use prumo_app::{
    AccessScope, LinearAnalysisOptions, ProjectGrant, ProjectService, SubstructureRequest,
};
use prumo_domain::LengthUnit;
use prumo_domain::dependencies::ResultState;
use prumo_domain::model::ModelEdit;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const H: f64 = 6.0;
const E_GPA: f64 = 25.0;
const POISSON: f64 = 0.2;
/// (x, y, lado da seção quadrada): rigidezes diferentes de propósito.
const COLUMNS: [(f64, f64, f64); 3] = [(0.0, 0.0, 0.3), (9.0, 0.0, 0.5), (3.0, 7.0, 0.4)];
const CM: [f64; 3] = [5.0, 3.0, H];
const FORCE_KN: [f64; 2] = [30.0, 80.0];
/// Caso linear sem discretização: tolerância fixada antes da comparação.
const REL: f64 = 1.0e-9;

fn service(directory: &tempfile::TempDir) -> ProjectService {
    ProjectService::open_scoped(
        directory.path().join("pavimento.prumo"),
        ProjectGrant {
            project_id: None,
            scopes: vec![
                AccessScope::Read,
                AccessScope::Model,
                AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "teste",
    )
    .unwrap()
    .with_solver_worker(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn edit(service: &ProjectService, value: Value) -> prumo_domain::Project {
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    service
        .edit_model(service.read().unwrap().revision, edit)
        .unwrap()
}

struct Floor {
    centre: Uuid,
    tops: Vec<Uuid>,
    diaphragm: Uuid,
    material: Uuid,
}

fn diaphragm(centre: Uuid, tops: &[Uuid], kind: &str, material: Uuid) -> Value {
    json!({"name":"Pavimento 1","kind":kind,"master_node_id":centre,"node_ids":tops,
        "slab":{"thickness_m":0.12,"material_id":material,"opening_ratio":0.1},
        "mass_centre":{"values":CM,"unit":"metre"},
        "justification":"Laje maciça contínua de 12 cm sem grandes aberturas."})
}

fn build(service: &ProjectService) -> Floor {
    service.create("Pavimento", LengthUnit::Metre).unwrap();
    let project = edit(
        service,
        json!({"edit":"add_material","material":{"name":"Concreto","family":"concrete",
        "elastic_modulus":{"value":E_GPA,"unit":"gigapascal"},
        "density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":POISSON}}),
    );
    let material = project.model.materials[0].id;
    let mut tops = Vec::new();
    for (k, (x, y, side)) in COLUMNS.iter().enumerate() {
        let section = Uuid::new_v4();
        edit(
            service,
            json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":format!("Quadrado {side}"),
            "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
                "revision":"1","data_license":"Dado original","original_record":null},
            "applicability":[],"customization":null,
            "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":side,"height_m":side}}}}),
        );
        let point =
            |z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
        let project = edit(
            service,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
            "name":format!("P{}", k + 1),"kind":"column","path":{"kind":"straight","start":point(0.0),"end":point(H)},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],
            "variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
            "connections":[null,null]}}}),
        );
        let member = project.model.analytical_members.last().unwrap();
        tops.push(member.end_node_id);
        edit(
            service,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base {}", k + 1),"node_id":member.start_node_id,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Fundação engastada."}}}),
        );
    }
    let project = edit(
        service,
        json!({"edit":"add_analytical_node","name":"CM","position":{"values":CM,"unit":"metre"}}),
    );
    let centre = project.model.analytical_nodes.last().unwrap().id;
    let id = Uuid::new_v4();
    edit(
        service,
        json!({"edit":"edit_mechanics","command":{"operation":"put_diaphragm","id":id,
        "diaphragm":diaphragm(centre, &tops, "rigid", material)}}),
    );
    edit(
        service,
        json!({"edit":"add_nodal_action","action":{"name":"Vento","application_node_id":centre,
        "force":{"values":[FORCE_KN[0],FORCE_KN[1],0],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
    Floor {
        centre,
        tops,
        diaphragm: id,
        material,
    }
}

fn run(
    service: &ProjectService,
    options: LinearAnalysisOptions,
) -> prumo_app::LinearAnalysisReport {
    service
        .run_linear_analysis(
            service.read().unwrap().revision,
            options,
            &AtomicBool::new(false),
        )
        .unwrap()
}

fn translation(result: &prumo_solver::AnalysisResult, node: Uuid) -> [f64; 6] {
    let d = result.cases[0]
        .displacements
        .iter()
        .find(|d| d.node == node.to_string())
        .unwrap();
    let t = d.translation_m.unwrap();
    let r = d.rotation_rad.unwrap();
    [t[0], t[1], t[2], r[0], r[1], r[2]]
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= REL * a.abs().max(b.abs()), "{a:e} ≠ {b:e}");
}

#[test]
fn product_floor_diaphragm_matches_hand_solution_and_is_invalidated() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let floor = build(&service);
    let report = run(&service, LinearAnalysisOptions::default());
    assert_eq!(report.status, "solved", "{:#?}", report);
    let result = report.result.as_ref().unwrap();
    // Hand system about CM. The torsion constant comes from the catalogue
    // section (numerical Saint-Venant), read from the translated input.
    let input = service
        .linear_analysis_input(&LinearAnalysisOptions::default())
        .unwrap()
        .input;
    let e = E_GPA * 1.0e9;
    let g = e / (2.0 * (1.0 + POISSON));
    let mut k = Matrix3::zeros();
    for (index, (x, y, side)) in COLUMNS.iter().enumerate() {
        let inertia = side.powi(4) / 12.0;
        let j = input
            .members
            .iter()
            .find(|m| m.end_node == floor.tops[index].to_string())
            .map(|m| match &m.section {
                prumo_solver::SectionDefinition::Constant { properties } => properties.torsion_j_m4,
                _ => unreachable!(),
            })
            .unwrap();
        let (kl, kt) = (3.0 * e * inertia / H.powi(3), g * j / H);
        let (dx, dy) = (x - CM[0], y - CM[1]);
        k += Matrix3::new(
            kl,
            0.0,
            -kl * dy,
            0.0,
            kl,
            kl * dx,
            -kl * dy,
            kl * dx,
            kl * (dx * dx + dy * dy) + kt,
        );
    }
    let s = k
        .lu()
        .solve(&Vector3::new(FORCE_KN[0] * 1e3, FORCE_KN[1] * 1e3, 0.0))
        .unwrap();
    let centre = translation(result, floor.centre);
    close(centre[0], s[0]);
    close(centre[1], s[1]);
    close(centre[5], s[2]);
    for (index, (x, y, _)) in COLUMNS.iter().enumerate() {
        let top = translation(result, floor.tops[index]);
        close(top[0], s[0] - s[2] * (y - CM[1]));
        close(top[1], s[1] + s[2] * (x - CM[0]));
    }
    let coupling = result.coupling.as_ref().unwrap();
    assert_eq!(coupling.dependent_dofs, 9);
    let d = &coupling.diaphragms[0];
    assert_eq!(d.mass_centre_m, Some(CM));
    assert!(d.rigidity_centre_m.is_some() && d.in_plane_check.as_ref().unwrap().passed);
    let record = report.record_id.unwrap();
    // Changing the diaphragm (a mechanical hypothesis) makes the record stale.
    edit(
        &service,
        json!({"edit":"edit_mechanics","command":{"operation":"put_diaphragm","id":floor.diaphragm,
        "diaphragm":diaphragm(floor.centre, &floor.tops, "flexible", floor.material)}}),
    );
    let state = service
        .read()
        .unwrap()
        .dependencies
        .results
        .iter()
        .find(|t| t.id == record)
        .unwrap()
        .state;
    assert_ne!(state, ResultState::Current);
    assert!(!service.last_linear_analysis().unwrap().unwrap().current);
    let report = run(&service, LinearAnalysisOptions::default());
    // Flexible: the CM node has no stiffness, the load is refused, not moved.
    assert_eq!(report.status, "refused");
    assert!(
        report
            .result
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.code == "load_on_inactive_dof")
    );
}

#[test]
fn product_conflicts_are_refused_before_solving_and_condensation_matches() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let floor = build(&service);
    let plain = run(&service, LinearAnalysisOptions::default());
    assert_eq!(plain.status, "solved");
    // Condensing the column tops (their free uz, rx, ry) gives the same answer.
    let condensed = run(
        &service,
        LinearAnalysisOptions {
            substructures: vec![SubstructureRequest {
                name: "Topos".into(),
                node_ids: floor.tops.clone(),
            }],
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(condensed.status, "solved", "{condensed:#?}");
    let (a, b) = (plain.result.unwrap(), condensed.result.unwrap());
    for node in floor.tops.iter().chain([&floor.centre]) {
        let (x, y) = (translation(&a, *node), translation(&b, *node));
        for k in 0..6 {
            assert!(
                (x[k] - y[k]).abs() <= 1e-10 * x[k].abs().max(1e-12),
                "{k}: {} {}",
                x[k],
                y[k]
            );
        }
    }
    close(
        b.cases[0].condensed_work_j.unwrap(),
        a.cases[0].strain_energy_j.unwrap(),
    );
    // A rigid link that also drives ux of a top already in the diaphragm.
    edit(
        &service,
        json!({"edit":"edit_mechanics","command":{"operation":"put_rigid_link","id":Uuid::new_v4(),"link":{
        "name":"Vínculo extra","master_node_id":floor.tops[1],"slave_node_id":floor.tops[0],
        "coupled":[true,false,false,false,false,false],"justification":"Ensaio de conflito."}}}),
    );
    let report = run(&service, LinearAnalysisOptions::default());
    assert_eq!(report.status, "refused");
    let result = report.result.unwrap();
    assert!(result.cases.is_empty());
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "conflicting_constraints")
        .unwrap();
    assert_eq!(d.node.as_deref(), Some(floor.tops[0].to_string().as_str()));
    assert_eq!(d.dof.as_deref(), Some("ux"));
}
