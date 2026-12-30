//! PRU-023: projeto real com laje sobre quatro pilares -> malha -> worker ->
//! registro no grafo. Referências independentes: limites analíticos do
//! pórtico (pilares em balanço e engastados-guiados), equilíbrio global e
//! contagens; o estudo de malha classifica cada grandeza.
use prumo_app::{
    AccessScope, LinearAnalysisOptions, ProjectGrant, ProjectService, SupportConnection,
    SurfaceMeshOptions,
};
use prumo_domain::Project;
use prumo_domain::dependencies::ResultState;
use prumo_domain::model::ModelEdit;
use prumo_solver::SingularityKind;
use prumo_solver::convergence::ConvergenceStatus;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const E_GPA: f64 = 30.0;
const SIDE: f64 = 0.3;
const HEIGHT: f64 = 3.0;
const LOAD_KN: f64 = 10.0;

fn service(directory: &tempfile::TempDir) -> ProjectService {
    ProjectService::open_scoped(
        directory.path().join("laje.prumo"),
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

fn edit(host: &ProjectService, value: Value) -> Project {
    let revision = host.read().unwrap().revision;
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    host.edit_model(revision, edit).unwrap()
}

pub struct Slab {
    pub object_id: Uuid,
    pub surface: Value,
    pub columns: Vec<Uuid>,
    pub loaded_node: Uuid,
}

/// Laje 4 x 4 m, 0,20 m, com abertura 1,0 x 0,8 m, sobre quatro pilares
/// 0,3 x 0,3 m de 3 m engastados na base; 10 kN horizontais (+X) no topo do
/// pilar da origem (`horizontal`) ou 10 kN verticais (−Z) no mesmo nó.
fn build(host: &ProjectService) -> Slab {
    build_with(host, true)
}

fn build_with(host: &ProjectService, horizontal: bool) -> Slab {
    host.create("Laje sobre pilares", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let project = edit(
        host,
        json!({"edit":"add_material","material":{"name":"Concreto de ensaio","family":"concrete",
        "elastic_modulus":{"value":E_GPA,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material = project.model.materials[0].id;
    let section = Uuid::new_v4();
    edit(
        host,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Pilar 30x30",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":SIDE,"height_m":SIDE}}}}),
    );
    let corners = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let mut columns = Vec::new();
    let point = |x: f64, y: f64, z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
    for (k, c) in corners.iter().enumerate() {
        let id = Uuid::new_v4();
        let project = edit(
            host,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("P{}", k + 1),"kind":"column","path":{"kind":"straight","start":point(c[0],c[1],0.0),"end":point(c[0],c[1],HEIGHT)},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}}}),
        );
        let base = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [c[0], c[1], 0.0])
            .unwrap()
            .id;
        edit(
            host,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base P{}", k + 1),"node_id":base,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Bloco de fundação de ensaio."}}}),
        );
        columns.push(id);
    }
    let surface = json!({"name":"Laje L1","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,0.0,HEIGHT],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":corners.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[{"name":"Shaft","outline":[{"x_m":2.5,"y_m":1.0},{"x_m":3.5,"y_m":1.0},{"x_m":3.5,"y_m":1.8},{"x_m":2.5,"y_m":1.8}]}],
        "thickness_m":0.2,"regions":[],
        "supports":columns.iter().zip(&corners).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let object_id = project
        .objects
        .iter()
        .find(|o| o.name == "Laje L1")
        .unwrap()
        .id;
    let top = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [0.0, 0.0, HEIGHT])
        .unwrap()
        .id;
    edit(
        host,
        json!({"edit":"add_nodal_action","action":{"name":"Vento","application_node_id":top,
        "force":{"values":if horizontal {[LOAD_KN,0.0,0.0]} else {[0.0,0.0,-LOAD_KN]},"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},"frame":{"kind":"engineering"}}}),
    );
    Slab {
        object_id,
        surface,
        columns,
        loaded_node: top,
    }
}

fn options(level: u32) -> LinearAnalysisOptions {
    LinearAnalysisOptions {
        surfaces: SurfaceMeshOptions {
            target_size_m: Some(1.5),
            refinement_level: level,
            local_refinement_factor: 0.5,
            ..SurfaceMeshOptions::default()
        },
        ..LinearAnalysisOptions::default()
    }
}

fn top_ux(report: &prumo_app::LinearAnalysisReport, host: &ProjectService, xy: [f64; 2]) -> f64 {
    let project = host.read().unwrap();
    let node = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [xy[0], xy[1], HEIGHT])
        .unwrap()
        .id
        .to_string();
    report.result.as_ref().unwrap().cases[0]
        .displacements
        .iter()
        .find(|d| d.node == node)
        .unwrap()
        .translation_m
        .unwrap()[0]
}

#[test]
fn slab_on_columns_is_meshed_shared_and_bounded_by_independent_frames() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let slab = build(&host);
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, options(1), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    assert!(!report.engineering_release);
    let mesh = &report.surfaces[0];
    assert_eq!(mesh.object_id, slab.object_id);
    assert_eq!(mesh.shared_nodes.len(), 4);
    assert!(mesh.area_error < 1e-9);
    assert!((mesh.area_m2 - (16.0 - 0.8)).abs() < 1e-9);
    let result = report.result.as_ref().unwrap();
    let case = &result.cases[0];
    assert_eq!(case.shells.len(), mesh.elements);
    assert!(case.equilibrium.passed);
    // Equilíbrio global: a soma das reações horizontais equilibra a ação.
    let rx: f64 = case.reactions.iter().map(|r| r.force_n[0]).sum();
    assert!((rx + LOAD_KN * 1e3).abs() < 1e-6 * LOAD_KN * 1e3);
    // Limites independentes: quatro pilares entre balanço (3EI/L³) e
    // engastado-guiado (12EI/L³). A hipótese de diafragma rígido (topos
    // iguais) NÃO vale: a laje se liga a cada pilar por um único nó, e uma
    // força concentrada no plano de uma membrana tem deslocamento singular
    // (logarítmico). O estudo de malha abaixo mostra a não convergência.
    let ei = E_GPA * 1e9 * SIDE.powi(4) / 12.0;
    let lower = LOAD_KN * 1e3 / (4.0 * 12.0 * ei / HEIGHT.powi(3));
    let upper = LOAD_KN * 1e3 / (4.0 * 3.0 * ei / HEIGHT.powi(3));
    let tops: Vec<f64> = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]]
        .iter()
        .map(|c| top_ux(&report, &host, *c))
        .collect();
    println!("topos {tops:?}, limites [{lower:.4e}, {upper:.4e}]");
    for t in &tops {
        assert!(*t > lower && *t < upper);
    }
    assert!(tops[0] > tops[2] && tops[1] > tops[2]);
    // Singularidades: ligações pontuais nos pilares, carga pontual e cantos da abertura.
    let region = &case.shell_regions[0];
    let kinds = |k: SingularityKind| {
        region
            .singular_points
            .iter()
            .filter(|p| p.kind == k)
            .count()
    };
    assert_eq!(kinds(SingularityKind::PointConnection), 4);
    assert_eq!(kinds(SingularityKind::PointLoad), 1);
    assert_eq!(kinds(SingularityKind::ReentrantCorner), 4);
    assert!(!region.peaks_usable_for_design);
    // Registro atual, com o número de cascas.
    let record = report.record_id.unwrap();
    let stored = host.read().unwrap();
    let trace = stored
        .dependencies
        .results
        .iter()
        .find(|t| t.id == record)
        .unwrap();
    assert_eq!(trace.state, ResultState::Current);
    let prumo_domain::dependencies::InspectionPayload::LinearAnalysis { shell_elements, .. } =
        &trace.payload
    else {
        panic!()
    };
    assert_eq!(*shell_elements, mesh.elements);
    let _ = slab.loaded_node;
}

#[test]
fn surface_thickness_opening_and_support_changes_invalidate_the_result() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let slab = build(&host);
    let run = |host: &ProjectService| {
        let revision = host.read().unwrap().revision;
        host.run_linear_analysis(revision, options(0), &AtomicBool::new(false))
            .unwrap()
    };
    let state = |host: &ProjectService, id: Uuid| {
        host.read()
            .unwrap()
            .dependencies
            .results
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .state
    };
    let first = run(&host);
    assert_eq!(first.status, "solved");
    let mut thicker = slab.surface.clone();
    thicker["thickness_m"] = json!(0.25);
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"update","object_id":slab.object_id,"surface":thicker}}),
    );
    assert_eq!(state(&host, first.record_id.unwrap()), ResultState::Stale);
    assert!(!host.last_linear_analysis().unwrap().unwrap().current);
    let second = run(&host);
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"set_openings","object_id":slab.object_id,"openings":[]}}),
    );
    assert_eq!(state(&host, second.record_id.unwrap()), ResultState::Stale);
    let third = run(&host);
    let supports: Vec<Value> = slab.surface["supports"].as_array().unwrap()[..3].to_vec();
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"set_supports","object_id":slab.object_id,"supports":supports}}),
    );
    assert_eq!(state(&host, third.record_id.unwrap()), ResultState::Stale);
    // Sem o quarto apoio a laje se liga a só três pilares: a análise continua
    // válida e o quarto pilar não é ligado por coincidência geométrica.
    let fourth = run(&host);
    assert_eq!(fourth.status, "solved");
    assert_eq!(fourth.surfaces[0].shared_nodes.len(), 3);
    let _ = slab.columns;
}

#[test]
fn untranslatable_surfaces_are_refused_with_codes_and_nothing_is_recorded() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let slab = build(&host);
    // Ponto de apoio fora do nó do pilar.
    let mut moved = slab.surface.clone();
    moved["supports"][0]["point"] = json!({"x_m":0.05,"y_m":0.0});
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"update","object_id":slab.object_id,"surface":moved}}),
    );
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, options(0), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        report
            .translation_issues
            .iter()
            .any(|i| i.code == "surface_support_without_member_node")
    );
    assert!(report.record_id.is_none());
    assert_eq!(host.read().unwrap().revision, revision);
    // Borda apoiada em viga: exige dividir a barra, recusada.
    let mut edge = slab.surface.clone();
    edge["edge_conditions"] =
        json!([{"edge":0,"behavior":{"kind":"candidate_support","object_id":slab.columns[0]}}]);
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"update","object_id":slab.object_id,"surface":edge}}),
    );
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, options(0), &AtomicBool::new(false))
        .unwrap();
    assert!(
        report
            .translation_issues
            .iter()
            .any(|i| i.code == "surface_edge_support_requires_member_split")
    );
    // Opções de malha inválidas.
    let mut bad = options(0);
    bad.surfaces.refinement_level = 9;
    let report = host
        .run_linear_analysis(revision, bad, &AtomicBool::new(false))
        .unwrap();
    assert!(
        report
            .translation_issues
            .iter()
            .any(|i| i.code == "invalid_mesh_options")
    );
}

fn study(host: &ProjectService) -> prumo_app::MeshStudyReport {
    study_with(host, options(0))
}

fn study_with(host: &ProjectService, options: LinearAnalysisOptions) -> prumo_app::MeshStudyReport {
    let revision = host.read().unwrap().revision;
    let study = host
        .run_mesh_study(revision, options, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(study.levels.len(), 3);
    assert!(study.levels.iter().all(|l| l.status == "solved"));
    assert_eq!(
        study.levels[1].shell_elements,
        4 * study.levels[0].shell_elements
    );
    assert!(!study.engineering_release);
    for q in &study.quantities {
        println!(
            "{:<28} {:<50} {:?} {:?} {:?}",
            q.quantity,
            q.region_id.clone().unwrap_or_default(),
            q.assessment.status,
            q.assessment.observed_order,
            q.assessment.gci_fine
        );
    }
    let regular_ok = study
        .quantities
        .iter()
        .filter(|q| !q.singular_region)
        .all(|q| q.assessment.status == ConvergenceStatus::Converged);
    assert_eq!(
        study.status,
        if regular_ok {
            "converged"
        } else {
            "not_converged"
        }
    );
    assert!(study.quantities.iter().any(|q| q.singular_region));
    study
}

fn status_of(study: &prumo_app::MeshStudyReport, quantity: &str) -> Vec<ConvergenceStatus> {
    study
        .quantities
        .iter()
        .filter(|q| q.quantity == quantity)
        .map(|q| q.assessment.status)
        .collect()
}

#[test]
fn mesh_study_shows_that_in_plane_point_connections_do_not_converge() {
    // Carga horizontal: a laje recebe forças concentradas no plano nos nós dos
    // pilares. Esperado (pré-registrado): trabalho externo e deslocamento NÃO
    // convergem; o estudo resulta `not_converged` e nada é aprovado.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    build(&host);
    let study = study(&host);
    assert_eq!(
        status_of(&study, "external_work"),
        vec![ConvergenceStatus::NotConverged]
    );
    assert_eq!(study.status, "not_converged");
    // B5: o registro carrega o estado do estudo, não `solved`.
    assert_eq!(
        recorded_status(&host, study.record_id.unwrap()),
        "mesh_study_not_converged"
    );
    let (last, current) = host.last_mesh_study().unwrap().unwrap();
    assert_eq!(last, study);
    assert!(current);
}

#[test]
fn mesh_study_reports_point_column_connections_as_not_converged_under_vertical_load() {
    // Expectativa registrada antes da execução: com carga vertical, trabalho
    // externo, reações e energia convergiriam. Resultado observado: NÃO
    // convergem (ordem observada do trabalho externo ≈ 0,45; GCI das reações
    // ≈ 12 a 20 %). Causa física: cada pilar se liga à laje por um único nó, e
    // um momento concentrado em placa tem rotação singular; a rigidez da
    // ligação pilar/laje cai com o refinamento. O teste fixa o comportamento
    // honesto (não convergido, nada liberado) e a pendência fica registrada em
    // docs/evidencias/PRU-023.md: ligar o pilar à laje pela seção do pilar.
    // A PRU-024 trata essa ligação: veja o teste seguinte.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    build_with(&host, false);
    let study = study(&host);
    assert_eq!(
        status_of(&study, "external_work"),
        vec![ConvergenceStatus::NotConverged]
    );
    assert_eq!(study.status, "not_converged");
    assert!(!study.engineering_release);
    // O pico na zona singular nunca é tratado como convergido.
    assert!(
        status_of(&study, "peak_moment_singular_zone")
            .iter()
            .all(|s| *s != ConvergenceStatus::Converged)
    );
}

// ------------------------------------------------------------ PRU-024

fn section_options(level: u32) -> LinearAnalysisOptions {
    let mut options = options(level);
    options.surfaces.support_connection = SupportConnection::Section;
    options
}

#[test]
fn section_connection_ties_the_column_section_and_converges_under_vertical_load() {
    // PRU-024. Expectativa registrada antes da execução: com cada pilar ligado
    // à laje pela sua seção (0,3 x 0,3 m, um quarto dentro da laje nos cantos),
    // por vínculos rígidos explícitos, o trabalho externo e as reações
    // verticais convergem pelo mesmo critério que falhou com um único nó.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let slab = build_with(&host, false);
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, section_options(1), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    let mesh = &report.surfaces[0];
    assert_eq!(mesh.section_links.len(), 4);
    let linked: usize = mesh.section_links.iter().map(|l| l.linked_nodes).sum();
    for link in &mesh.section_links {
        assert!(slab.columns.contains(&link.support_object_id));
        assert_eq!(link.shape, "rectangle");
        // Canto do pilar dentro da laje: ao menos os três vértices recortados.
        assert!(link.linked_nodes >= 3, "{link:?}");
    }
    let result = report.result.as_ref().unwrap();
    let coupling = result.coupling.as_ref().unwrap();
    assert_eq!(coupling.dependent_dofs, 6 * linked);
    let case = &result.cases[0];
    assert!(case.equilibrium.passed);
    let rz: f64 = case.reactions.iter().map(|r| r.force_n[2]).sum();
    assert!((rz - LOAD_KN * 1e3).abs() < 1e-6 * LOAD_KN * 1e3);
    // A região rígida tem cantos: os picos de momento junto ao pilar seguem
    // em zona singular e nunca são valores de dimensionamento.
    let region = &case.shell_regions[0];
    assert!(!region.singular_points.is_empty());
    assert!(!region.peaks_usable_for_design);

    let study = study_with(&host, section_options(0));
    let point = study_with(&host, options(0));
    let work = status_of(&study, "external_work");
    println!(
        "seção: trabalho {work:?}; nó único: {:?}",
        status_of(&point, "external_work")
    );
    assert_eq!(work, vec![ConvergenceStatus::Converged]);
    assert_eq!(
        status_of(&point, "external_work"),
        vec![ConvergenceStatus::NotConverged]
    );
    assert_eq!(
        status_of(&study, "max_translation"),
        vec![ConvergenceStatus::Converged]
    );
    // Observado e fixado: a energia de deformação da região de casca e o pico
    // de momento fora das zonas singulares ainda não convergem (os cantos da
    // região rígida concentram esforços além do raio de exclusão). O estudo
    // inteiro continua `not_converged` e nada é liberado.
    assert_eq!(study.status, "not_converged");
    assert!(!study.engineering_release);
}

#[test]
fn semirigid_diaphragm_uses_the_slab_shells_and_refuses_nodes_outside_them() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    build(&host);
    let project = host.read().unwrap();
    let at = |x: f64, y: f64, z: f64| {
        project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [x, y, z])
            .unwrap()
            .id
    };
    let tops = [
        at(4.0, 0.0, HEIGHT),
        at(4.0, 4.0, HEIGHT),
        at(0.0, 4.0, HEIGHT),
    ];
    let master = at(0.0, 0.0, HEIGHT);
    let base = at(4.0, 4.0, 0.0);
    let diaphragm = Uuid::new_v4();
    let put = |host: &ProjectService, nodes: Vec<Uuid>| {
        edit(
            host,
            json!({"edit":"edit_mechanics","command":{"operation":"put_diaphragm","id":diaphragm,
            "diaphragm":{"name":"Pavimento 1","kind":"semi_rigid","master_node_id":master,"node_ids":nodes,
            "slab":null,"mass_centre":null,"justification":"Laje modelada em cascas."}}}),
        )
    };
    put(&host, tops.to_vec());
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, options(1), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    let result = report.result.as_ref().unwrap();
    let floor = &result.coupling.as_ref().unwrap().diaphragms[0];
    assert_eq!(floor.kind, prumo_solver::DiaphragmKind::SemiRigid);
    assert_eq!(floor.dependent_dofs, 0);
    let distortion = &floor.in_plane_distortion[0];
    assert!(distortion.max_in_plane_displacement_m > 0.0);
    assert!(distortion.ratio.is_finite());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "semirigid_diaphragm_hypothesis")
    );
    // A base do pilar está em outro nível: o domínio recusa o diafragma na
    // edição (plano horizontal), sem gravar.
    let mut nodes = tops.to_vec();
    nodes.push(base);
    let before = host.read().unwrap().revision;
    let edit_value: ModelEdit = serde_json::from_value(json!({"edit":"edit_mechanics","command":{"operation":"put_diaphragm","id":diaphragm,
        "diaphragm":{"name":"Pavimento 1","kind":"semi_rigid","master_node_id":master,"node_ids":nodes,
        "slab":null,"mass_centre":null,"justification":"Laje modelada em cascas."}}}))
    .unwrap();
    let error = host.edit_model(before, edit_value).unwrap_err();
    assert!(
        format!("{error}").contains("plano horizontal XY"),
        "{error}"
    );
    assert_eq!(host.read().unwrap().revision, before);
    // Um nó no mesmo nível, mas fora das cascas: recusado pelo motor com o nó.
    let outside = edit(
        &host,
        json!({"edit":"add_analytical_node","name":"Fora da laje","position":{"values":[6.0,0.0,HEIGHT],"unit":"metre"}}),
    )
    .model
    .analytical_nodes
    .last()
    .unwrap()
    .id;
    let mut nodes = tops.to_vec();
    nodes.push(outside);
    put(&host, nodes);
    let revision = host.read().unwrap().revision;
    let report = host
        .run_linear_analysis(revision, options(0), &AtomicBool::new(false))
        .unwrap();
    assert_ne!(report.status, "solved");
    let refused = report
        .result
        .as_ref()
        .unwrap()
        .diagnostics
        .iter()
        .find(|d| d.code == "semirigid_diaphragm_requires_shells")
        .unwrap();
    assert_eq!(refused.node.as_deref(), Some(outside.to_string().as_str()));
}

fn recorded_status(host: &ProjectService, record: Uuid) -> String {
    let stored = host.read().unwrap();
    let trace = stored
        .dependencies
        .results
        .iter()
        .find(|t| t.id == record)
        .unwrap();
    let prumo_domain::dependencies::InspectionPayload::LinearAnalysis { status, .. } =
        &trace.payload
    else {
        panic!()
    };
    status.clone()
}

#[test]
fn review_refusals_for_mesh_options_formulation_and_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    build(&host);
    let revision = host.read().unwrap().revision;
    let started = std::time::Instant::now();
    // A2: tamanho abaixo do mínimo e parâmetros degenerados recusados sem malhar.
    for surfaces in [
        SurfaceMeshOptions {
            target_size_m: Some(1.0e-6),
            ..SurfaceMeshOptions::default()
        },
        SurfaceMeshOptions {
            local_refinement_factor: 1.0e-6,
            ..SurfaceMeshOptions::default()
        },
        SurfaceMeshOptions {
            grading: 1.0e-9,
            ..SurfaceMeshOptions::default()
        },
        // M4: integração completa só para estudo de travamento do motor.
        SurfaceMeshOptions {
            formulation: prumo_solver::ShellFormulation::FullIntegrationLockingStudy,
            ..SurfaceMeshOptions::default()
        },
    ] {
        let report = host
            .run_linear_analysis(
                revision,
                LinearAnalysisOptions {
                    surfaces: surfaces.clone(),
                    ..LinearAnalysisOptions::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(report.status, "refused_by_translation", "{surfaces:?}");
        assert!(report.record_id.is_none());
        assert!(report.result.is_none());
        assert!(
            report
                .translation_issues
                .iter()
                .any(|i| i.code == "invalid_mesh_options"
                    || i.code == "locking_study_formulation_refused"),
            "{:?}",
            report.translation_issues
        );
    }
    // A2: acima dos mínimos, mas com contagem estimada acima do limite.
    let report = host
        .run_linear_analysis(
            revision,
            LinearAnalysisOptions {
                surfaces: SurfaceMeshOptions {
                    target_size_m: Some(0.01),
                    ..SurfaceMeshOptions::default()
                },
                ..LinearAnalysisOptions::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        report
            .translation_issues
            .iter()
            .any(|i| i.code == "surface_mesh_invalid")
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    // A2: cancelamento antes e durante o estudo: nada registrado.
    assert!(
        host.run_linear_analysis(revision, options(0), &AtomicBool::new(true))
            .is_err()
    );
    assert!(
        host.run_mesh_study(revision, options(0), &AtomicBool::new(true))
            .is_err()
    );
    assert_eq!(host.read().unwrap().revision, revision);
}

/// Laje quadrada `size` x `size` m sobre pilares (x, y, lado da seção) de
/// 3 m; `above`: lado da seção de um pilar que continua acima do primeiro,
/// ligado ao mesmo nó do topo.
fn columns_slab(host: &ProjectService, size: f64, columns: &[(f64, f64, f64)], above: Option<f64>) {
    host.create("Ligação pela seção", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let project = edit(
        host,
        json!({"edit":"add_material","material":{"name":"Concreto de ensaio","family":"concrete",
        "elastic_modulus":{"value":E_GPA,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material = project.model.materials[0].id;
    let section = |side: f64| {
        let id = Uuid::new_v4();
        edit(
            host,
            json!({"edit":"put_catalog_entry","entry":{"id":id,"revision":1,"name":format!("Pilar {side}"),
            "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
            "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":side,"height_m":side}}}}),
        );
        id
    };
    let point = |x: f64, y: f64, z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
    let member = |name: String, start: Value, end: Value, side: f64, connections: Value| {
        let id = Uuid::new_v4();
        let section = section(side);
        edit(
            host,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":name,"kind":"column","path":{"kind":"straight","start":start,"end":end},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":connections}}}),
        );
        id
    };
    let mut supports = Vec::new();
    for (k, (x, y, side)) in columns.iter().enumerate() {
        let id = member(
            format!("P{k}"),
            point(*x, *y, 0.0),
            point(*x, *y, HEIGHT),
            *side,
            json!([null, null]),
        );
        supports.push(json!({"object_id":id,"point":{"x_m":x,"y_m":y}}));
    }
    if let Some(side) = above {
        let (x, y, _) = columns[0];
        let top = host
            .read()
            .unwrap()
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [x, y, HEIGHT])
            .unwrap()
            .id;
        member(
            "Lance superior".into(),
            point(x, y, HEIGHT),
            point(x, y, 2.0 * HEIGHT),
            side,
            json!([top, null]),
        );
    }
    let outline = [[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]];
    let surface = json!({"name":"Laje","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,0.0,HEIGHT],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":outline.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":0.2,"regions":[],"supports":supports,"edge_conditions":[]});
    edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
}

fn section_issues(
    host: &ProjectService,
) -> (String, Vec<String>, Vec<prumo_app::SurfaceMeshSummary>) {
    let revision = host.read().unwrap().revision;
    let mut options = section_options(0);
    options.surfaces.target_size_m = Some(0.25);
    let report = host
        .run_linear_analysis(revision, options, &AtomicBool::new(false))
        .unwrap();
    let codes = report
        .translation_issues
        .iter()
        .map(|i| format!("{} {}", i.code, i.message))
        .collect();
    (report.status, codes, report.surfaces)
}

/// Revisão da ligação pela seção: cada situação ambígua tem recusa própria
/// antes do cálculo, citando as peças; a seção parcialmente fora da laje é
/// aceita com aviso no resumo.
#[test]
fn ambiguous_section_links_are_refused_before_solving() {
    let has = |issues: &[String], code: &str| issues.iter().any(|i| i.starts_with(code));
    // Nó de outro pilar dentro da seção (pilares a 0,1 m, seção 0,3 m).
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 2.0, &[(0.8, 1.0, 0.3), (0.9, 1.0, 0.3)], None);
    let (status, issues, _) = section_issues(&host);
    assert_eq!(status, "refused_by_translation");
    assert!(
        has(&issues, "section_link_contains_other_support"),
        "{issues:#?}"
    );
    // Seções sobrepostas sem nó de apoio dentro da outra: nós da malha na
    // interseção seguiriam dois pilares; a mensagem cita os dois.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 2.0, &[(0.8, 1.0, 0.3), (1.05, 1.0, 0.3)], None);
    let (status, issues, _) = section_issues(&host);
    assert_eq!(status, "refused_by_translation");
    let overlap = issues
        .iter()
        .find(|i| i.starts_with("section_link_overlap"))
        .unwrap_or_else(|| panic!("{issues:#?}"));
    let project = host.read().unwrap();
    let names: Vec<String> = project
        .objects
        .iter()
        .filter(|o| o.name.starts_with('P'))
        .map(|o| o.id.to_string())
        .collect();
    assert!(
        names.iter().all(|id| overlap.contains(id.as_str())),
        "{overlap}"
    );
    drop(project);
    // Seção maior que a laje inteira.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 0.2, &[(0.1, 0.1, 0.3)], None);
    let (status, issues, _) = section_issues(&host);
    assert_eq!(status, "refused_by_translation");
    assert!(has(&issues, "section_link_covers_surface"), "{issues:#?}");
    // Pilar que atravessa a laje com mudança de seção (0,3 abaixo, 0,4 acima).
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 2.0, &[(1.0, 1.0, 0.3)], Some(0.4));
    let (status, issues, _) = section_issues(&host);
    assert_eq!(status, "refused_by_translation");
    assert!(has(&issues, "section_link_section_change"), "{issues:#?}");
    // Mesma seção acima e abaixo: aceito, sem aviso.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 2.0, &[(1.0, 1.0, 0.3)], Some(0.3));
    let (_, issues, surfaces) = section_issues(&host);
    assert!(
        !issues.iter().any(|i| i.starts_with("section_link")),
        "{issues:#?}"
    );
    assert!(surfaces[0].section_links[0].notes.is_empty());
    assert!(surfaces[0].section_links[0].linked_nodes >= 4);
    // Pilar de canto: três quartos da seção fora da laje, aceito com aviso.
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    columns_slab(&host, 2.0, &[(0.0, 0.0, 0.3)], None);
    let (_, issues, surfaces) = section_issues(&host);
    assert!(
        !issues.iter().any(|i| i.starts_with("section_link")),
        "{issues:#?}"
    );
    let notes = &surfaces[0].section_links[0].notes;
    assert!(
        notes.len() == 1 && notes[0].contains("fora do material"),
        "{notes:?}"
    );
}
