//! PRU-024: vínculo rígido e condensação por um processo MCP real, com a
//! mesma resposta do serviço usado pela interface, e conflito localizado.
use super::*;
use crate::access_tests::sdk_options;
use uuid::Uuid;

const LENGTH: f64 = 4.0;
const ECC: f64 = 0.5;
const PUSH: f64 = 10.0e3;
const TIP: f64 = 10.0e3;

async fn model_edit(
    client: &RunningService<RoleClient, SdkClient>,
    revision: u64,
    edit: Value,
) -> u64 {
    let result = call(
        client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":edit}),
    )
    .await;
    result["project"]["revision"].as_u64().unwrap()
}

fn link(master: Uuid, slave: Uuid, coupled: [bool; 6]) -> Value {
    json!({"edit":"edit_mechanics","command":{"operation":"put_rigid_link","id":Uuid::new_v4(),"link":{
        "name":"Console","master_node_id":master,"slave_node_id":slave,"coupled":coupled,
        "justification":"Console rígido de apoio do equipamento."}}})
}

#[tokio::test]
async fn mcp_solves_rigid_link_like_the_ui_service_and_locates_conflicts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("coupling.prumo");
    let (host, _, tip) = super::analysis_tests::cantilever(&path);
    let start = host.read().unwrap().model.analytical_members[0].start_node_id;
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|tool| tool.name == "prumo.analysis.run")
        .unwrap();
    assert!(
        run_tool.input_schema["properties"]
            .get("substructures")
            .is_some()
    );
    let mut revision = host.read().unwrap().revision;
    // Eccentric node C above the tip, joined by a rigid link, pushed along X.
    revision = model_edit(
        &client,
        revision,
        json!({"edit":"add_analytical_node","name":"C","position":{"values":[LENGTH,0.0,ECC],"unit":"metre"}}),
    )
    .await;
    let c = host
        .read()
        .unwrap()
        .model
        .analytical_nodes
        .last()
        .unwrap()
        .id;
    revision = model_edit(&client, revision, link(tip, c, [true; 6])).await;
    revision = model_edit(
        &client,
        revision,
        json!({"edit":"add_nodal_action","action":{"name":"Empurrão","application_node_id":c,
        "force":{"values":[10,0,0],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    )
    .await;
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    // Closed form: N = P; θy at the tip from the vertical load and the couple e·P.
    let (e, area, iy) = (200.0e9, 0.2 * 0.4, 0.2 * 0.4_f64.powi(3) / 12.0);
    let theta = TIP * LENGTH * LENGTH / (2.0 * e * iy) + ECC * PUSH * LENGTH / (e * iy);
    let expected = PUSH * LENGTH / (e * area) + ECC * theta;
    let result = &report["result"];
    let ux = result["cases"][0]["displacements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["node"] == c.to_string())
        .unwrap()["translation_m"][0]
        .as_f64()
        .unwrap();
    assert!(
        (ux - expected).abs() <= 1.0e-9 * expected,
        "{ux} {expected}"
    );
    assert_eq!(result["coupling"]["dependent_dofs"], 6);
    let forces = result["cases"][0]["constraint_forces"].as_array().unwrap();
    assert_eq!(forces[0]["node"], c.to_string());
    assert!((forces[0]["force_n"][0].as_f64().unwrap() + PUSH).abs() <= 1.0e-6);
    // The same service, called directly as the interface does, gives the same numbers.
    let direct = ProjectService::open_scoped(
        &path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "ui",
    )
    .unwrap()
    .run_linear_analysis(
        host.read().unwrap().revision,
        prumo_app::LinearAnalysisOptions::default(),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        result["cases"],
        serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap()
    );
    // Condensing the tip node through MCP keeps the answer.
    let revision = host.read().unwrap().revision;
    let condensed = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"substructures":[{"name":"Ponta","node_ids":[tip]}]}),
    )
    .await;
    assert_eq!(condensed["status"], "solved", "{condensed}");
    let work = condensed["result"]["cases"][0]["condensed_work_j"]
        .as_f64()
        .unwrap();
    let energy = result["cases"][0]["strain_energy_j"].as_f64().unwrap();
    assert!((work - energy).abs() <= 1.0e-9 * energy, "{work} {energy}");
    // A second master for ux of C: refused before solving, located.
    let revision = model_edit(
        &client,
        host.read().unwrap().revision,
        link(start, c, [true, false, false, false, false, false]),
    )
    .await;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision}),
    )
    .await;
    assert_eq!(refused["status"], "refused", "{refused}");
    assert!(refused["result"]["cases"].as_array().unwrap().is_empty());
    let diagnostic = refused["result"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "conflicting_constraints")
        .unwrap()
        .clone();
    assert_eq!(diagnostic["node"], c.to_string());
    assert_eq!(diagnostic["dof"], "ux");
    assert!(diagnostic["constraint"].is_string());
    client.cancel().await.unwrap();
}
