//! PRU-016 through a real MCP child process and the same service used by the UI.
use super::*;
use prumo_domain::model::ModelEdit;
use uuid::Uuid;

fn portal(path: &Path) -> (ProjectService, Vec<Uuid>, Vec<Uuid>) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let mut project = host.create("Pórtico MCP", LengthUnit::Metre).unwrap();
    let mut nodes = Vec::new();
    for (name, at) in [
        ("B1", [0., 0., 0.]),
        ("B2", [6., 0., 0.]),
        ("T1", [0., 0., 3.]),
        ("T2", [6., 0., 3.]),
    ] {
        let edit: ModelEdit =
            serde_json::from_value(json!({"edit":"add_analytical_node","name":name,
            "position":{"values":at,"unit":"metre"}}))
            .unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
        nodes.push(project.model.analytical_nodes.last().unwrap().id);
    }
    let mut members = Vec::new();
    for (name, a, b) in [("P1", 0, 2), ("P2", 1, 3), ("V1", 2, 3)] {
        let edit: ModelEdit =
            serde_json::from_value(json!({"edit":"add_analytical_member","name":name,
            "start_node_id":nodes[a],"end_node_id":nodes[b],"local_y":[0,1,0]}))
            .unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
        members.push(project.model.analytical_members.last().unwrap().id);
    }
    (host, nodes, members)
}

fn fixed(node: Uuid, name: &str) -> Value {
    json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
        "name":name,"node_id":node,"frame":{"kind":"engineering"},
        "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
        "template":"fixed","justification":"Bloco de fundação."}}})
}
fn hinge(member: Uuid, end: &str) -> Value {
    json!({"edit":"edit_mechanics","command":{"operation":"put_release","id":Uuid::new_v4(),"release":{
        "member_id":member,"end":end,"conditions":[{"kind":"continuous"},{"kind":"continuous"},{"kind":"continuous"},
        {"kind":"continuous"},{"kind":"released"},{"kind":"continuous"}],"template":"hinge","justification":"Ligação articulada."}}})
}

#[tokio::test]
async fn mcp_shows_restraints_refuses_contradictions_and_matches_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mechanics.prumo");
    let (host, nodes, members) = portal(&path);
    let client = sdk(&path, true).await;
    let mut revision = host.read().unwrap().revision;
    for (index, node) in nodes[..2].iter().enumerate() {
        let result = call(
            &client,
            "prumo.model.edit",
            json!({"expected_revision":revision,"edit":fixed(*node, &format!("Engaste {index}"))}),
        )
        .await;
        revision = result["project"]["revision"].as_u64().unwrap();
    }
    // Contradiction: a second support on the same node, located by name and node.
    let denied = client
        .call_tool(
            CallToolRequestParams::new("prumo.model.edit").with_arguments(
                json!({"expected_revision":revision,"edit":fixed(nodes[0], "Engaste repetido")})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true));
    let message = serde_json::to_string(&denied.structured_content).unwrap();
    assert!(
        message.contains("Engaste repetido") && message.contains("B1"),
        "{message}"
    );
    assert_eq!(host.read().unwrap().revision, revision, "recusa sem gravar");

    let report = call(&client, "prumo.mechanics.inspect", json!({})).await;
    assert_eq!(report["counts"]["restrained"], 12);
    assert_eq!(report["counts"]["free"], 12);
    assert_eq!(report["engineering_release"], false);
    assert!(report["library"].as_array().unwrap().len() >= 9);

    // Two hinges at T1 through MCP produce the mechanism diagnosis.
    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":hinge(members[2], "start")}),
    )
    .await;
    revision = result["project"]["revision"].as_u64().unwrap();
    call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":hinge(members[0], "end")}),
    )
    .await;
    let report = call(&client, "prumo.mechanics.inspect", json!({})).await;
    let codes: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| d["code"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes, vec!["duplicate_hinge_mechanism"]);
    // The UI calls the same service method and receives the same report.
    let ui = host.mechanics_report().unwrap();
    assert_eq!(ui["diagnostics"], report["diagnostics"]);
    assert_eq!(ui["snapshot_sha256"], report["snapshot_sha256"]);
    client.cancel().await.unwrap();
}

/// PRU-022: tirante gravado pelo MCP, com o esquema publicado, a contradição
/// localizada e a retirada.
#[tokio::test]
async fn mcp_stores_a_tie_refuses_contradictions_and_removes_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tie.prumo");
    let (host, _, members) = portal(&path);
    let client = sdk(&path, true).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = tools
        .iter()
        .find(|t| t.name == "prumo.model.edit")
        .map(|t| serde_json::to_string(&t.input_schema).unwrap())
        .unwrap();
    assert!(schema.contains("put_one_way_member"));
    let id = Uuid::new_v4();
    let tie = |behavior: Value| {
        json!({"edit":"edit_mechanics","command":{"operation":"put_one_way_member","id":id,
            "member":{"member_id":members[2],"behavior":behavior,"justification":"Cabo de aço."}}})
    };
    let revision = host.read().unwrap().revision;
    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":tie(json!({"kind":"cable","pretension_n":1500.5}))}),
    )
    .await;
    let revision = result["project"]["revision"].as_u64().unwrap();
    let stored = prumo_domain::mechanics::state(&host.read().unwrap()).unwrap();
    assert_eq!(
        stored.one_way_members[0].spec.behavior,
        prumo_domain::mechanics::OneWayBehavior::Cable {
            pretension_n: 1500.5
        }
    );
    // A barra passa a aparecer só com rigidez axial.
    let report = call(&client, "prumo.mechanics.inspect", json!({})).await;
    assert!(report.to_string().contains("\"axial_only\":true"));
    let denied = client
        .call_tool(
            CallToolRequestParams::new("prumo.model.edit").with_arguments(
                json!({"expected_revision":revision,"edit":hinge(members[2], "start")})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true));
    let message = serde_json::to_string(&denied.structured_content).unwrap();
    assert!(message.contains("V1"), "{message}");
    assert_eq!(host.read().unwrap().revision, revision, "recusa sem gravar");
    call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_mechanics","command":{"operation":"remove","id":id}}}),
    )
    .await;
    let state = prumo_domain::mechanics::state(&host.read().unwrap()).unwrap();
    assert!(state.one_way_members.is_empty());
    client.cancel().await.unwrap();
}
