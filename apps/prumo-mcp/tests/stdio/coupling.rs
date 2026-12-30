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
    // A second link on C: the model refuses it at the edit, nothing written.
    let before = host.read().unwrap().revision;
    let refused_edit = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("prumo.model.edit".to_owned()).with_arguments(
                json!({"expected_revision":before,
                    "edit":link(start, c, [true, false, false, false, false, false])})
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(refused_edit.is_error, Some(true));
    assert!(format!("{refused_edit:?}").contains("dependência redundante"));
    assert_eq!(host.read().unwrap().revision, before);
    // Schema limits are enforced by the common service, not only published:
    // 65 subsystems, an empty name and an empty node list are refused.
    let many: Vec<Value> = (0..65)
        .map(|k| json!({"name":format!("S{k}"),"node_ids":[tip]}))
        .collect();
    for substructures in [
        json!(many),
        json!([{"name":" ","node_ids":[tip]}]),
        json!([{"name":"Vazio","node_ids":[]}]),
    ] {
        let limited = call(
            &client,
            "prumo.analysis.run",
            json!({"expected_revision":before,"substructures":substructures}),
        )
        .await;
        assert_eq!(limited["status"], "refused_by_translation", "{limited}");
        let codes: Vec<&str> = limited["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["code"].as_str())
            .collect();
        assert!(
            codes.contains(&"too_many_substructures") || codes.contains(&"invalid_substructure"),
            "{codes:?}"
        );
        assert!(limited["result"].is_null());
    }
    // A diaphragm with nodes on different levels (start at z = 0, C at
    // z = 0.5 m) is refused by the domain at the edit, through MCP.
    let diaphragm = |master: Uuid| {
        json!({"edit":"edit_mechanics","command":{"operation":"put_diaphragm","id":Uuid::new_v4(),
        "diaphragm":{"name":"Piso","kind":"rigid","master_node_id":master,"node_ids":[c],
        "slab":null,"mass_centre":null,"justification":"Ensaio de conflito."}}})
    };
    let tilted = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("prumo.model.edit".to_owned()).with_arguments(
                json!({"expected_revision":before,"edit":diaphragm(start)})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(tilted.is_error, Some(true));
    assert!(
        format!("{tilted:?}").contains("plano horizontal XY"),
        "{tilted:?}"
    );
    assert_eq!(host.read().unwrap().revision, before);
    // A rigid diaphragm on the level of C that also governs ux of C passes
    // the model (different kinds of constraint) and is refused by the engine
    // before solving, located by node, degree and constraint.
    let revision = model_edit(
        &client,
        before,
        json!({"edit":"add_analytical_node","name":"D","position":{"values":[0.0,0.0,ECC],"unit":"metre"}}),
    )
    .await;
    let level = host
        .read()
        .unwrap()
        .model
        .analytical_nodes
        .last()
        .unwrap()
        .id;
    let revision = model_edit(&client, revision, diaphragm(level)).await;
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

/// Laje em cascas ligada aos pilares pela seção (vínculos rígidos gerados na
/// tradução), pelo processo MCP real e pelo serviço da interface.
#[tokio::test]
async fn mcp_ties_columns_to_shells_over_the_section_like_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje-secao.prumo");
    let (host, _) = super::analysis_tests::slab_on_columns(&path);
    let revision = host.read().unwrap().revision;
    let surfaces =
        json!({"target_size_m":2.0,"local_refinement_factor":0.5,"support_connection":"section"});
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|tool| tool.name == "prumo.analysis.run")
        .unwrap();
    assert!(
        run_tool.input_schema["properties"]["surfaces"]["properties"]
            .get("support_connection")
            .is_some()
    );
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"surfaces":surfaces}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    let links = report["surfaces"][0]["section_links"].as_array().unwrap();
    assert_eq!(links.len(), 4);
    let linked: u64 = links
        .iter()
        .map(|l| l["linked_nodes"].as_u64().unwrap())
        .sum();
    assert!(
        links
            .iter()
            .all(|l| l["linked_nodes"].as_u64().unwrap() >= 3)
    );
    assert_eq!(
        report["result"]["coupling"]["dependent_dofs"]
            .as_u64()
            .unwrap(),
        6 * linked
    );
    let case = &report["result"]["cases"][0];
    assert_eq!(case["equilibrium"]["passed"], true);
    let vertical: f64 = case["reactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["force_n"][2].as_f64().unwrap())
        .sum();
    assert!((vertical - 10.0e3).abs() <= 1e-6 * 10.0e3);

    // Mesmo serviço da interface: mesmas ligações e mesmos números.
    let options: prumo_app::LinearAnalysisOptions =
        serde_json::from_value(json!({"formulation":"euler_bernoulli","surfaces":surfaces}))
            .unwrap();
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
        options,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&direct.surfaces[0].section_links).unwrap(),
        report["surfaces"][0]["section_links"]
    );
    let direct_cases = serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap();
    let (mut mcp, mut ui) = (Vec::new(), Vec::new());
    super::analysis_tests::flatten("", &report["result"]["cases"], &mut mcp);
    super::analysis_tests::flatten("", &direct_cases, &mut ui);
    assert_eq!(mcp.len(), ui.len());
    let mut scale = std::collections::BTreeMap::<String, f64>::new();
    for (key, value) in &ui {
        if let Ok(v) = value {
            let entry = scale.entry(key.clone()).or_insert(0.0);
            *entry = entry.max(v.abs());
        }
    }
    for ((key_a, a), (key_b, b)) in mcp.iter().zip(&ui) {
        assert_eq!(key_a, key_b);
        match (a, b) {
            (Ok(x), Ok(y)) => assert!(
                (x - y).abs() <= 1e-9 * scale[key_a].max(f64::MIN_POSITIVE),
                "{key_a}: {x} vs {y}"
            ),
            (Err(x), Err(y)) => assert_eq!(x, y, "{key_a}"),
            _ => panic!("{key_a}"),
        }
    }
    client.cancel().await.unwrap();
}
