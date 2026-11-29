use prumo_app::{AccessMode, ProjectService};
use prumo_domain::layout::LayoutEdit;
use prumo_domain::model::{ModelEdit, PhysicalRole, PointInput};
use prumo_domain::precalculation::PrecalculationEdit;
use prumo_domain::transactions::{TransactionHistoryRequest, TransactionRequest};
use prumo_domain::{Command, Discipline, LengthUnit};
use uuid::Uuid;

#[test]
fn level_batch_previews_applies_undoes_and_reopens_two_hundred_pieces() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lote-pru019.prumo");
    let service = ProjectService::open(&path, AccessMode::ReadWrite, "revisor de lote").unwrap();
    let mut project = service
        .create("Lote de 200 peças", LengthUnit::Centimetre)
        .unwrap();
    for begin in [0, 100] {
        let operations = (begin..begin + 100)
            .map(|i| {
                let position = |x| PointInput {
                    values: [x, 10.0 * f64::from(i), 0.0],
                    unit: LengthUnit::Centimetre,
                };
                Command::EditModel {
                    expected_revision: project.revision,
                    edit: ModelEdit::AddPhysical {
                        name: format!("Peça {i}"),
                        discipline: Discipline::Structure,
                        start: position(0.0),
                        end: position(100.0),
                        role: PhysicalRole::VisualOnly,
                        material_id: None,
                        environment_id: None,
                    },
                }
            })
            .collect();
        project = service
            .execute_transaction(TransactionRequest::new(&project, operations))
            .unwrap()
            .project;
    }
    let level_id = Uuid::new_v4();
    let before = service
        .edit_model(
            project.revision,
            ModelEdit::EditLayout {
                command: LayoutEdit::PutLevel {
                    id: level_id,
                    name: "Nível de teste".into(),
                    elevation: "3 m".into(),
                },
            },
        )
        .unwrap();
    let ids: Vec<_> = before.objects.iter().map(|item| item.id).collect();
    let edit = |ids| ModelEdit::EditPrecalculation {
        command: PrecalculationEdit::SetLevelBatch {
            object_ids: ids,
            level_id,
            offset: "25 cm".into(),
        },
    };
    let original_bytes = std::fs::read(&path).unwrap();
    let preview = service
        .preview_transaction(TransactionRequest::new(
            &before,
            vec![Command::EditModel {
                expected_revision: before.revision,
                edit: edit(ids.clone()),
            }],
        ))
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original_bytes);
    let applied = service.apply_transaction(&preview.plan_sha256).unwrap();
    assert_eq!(applied.project.units, LengthUnit::Centimetre);
    for (old, new) in before.objects.iter().zip(&applied.project.objects) {
        assert_eq!(old.id, new.id);
        assert_eq!(
            new.start_m.as_array(),
            [old.start_m[0], old.start_m[1], 3.25]
        );
        assert_eq!(new.end_m.as_array(), [old.end_m[0], old.end_m[1], 3.25]);
    }
    assert_eq!(
        prumo_domain::layout::state(&applied.project)
            .unwrap()
            .bindings
            .len(),
        200
    );
    drop(service);
    let reopened = ProjectService::open(&path, AccessMode::ReadWrite, "revisor de lote").unwrap();
    let reverted = reopened
        .undo_transaction(TransactionHistoryRequest::new(
            &applied.project,
            applied.receipt.command_id,
        ))
        .unwrap();
    assert_eq!(reverted.project.objects, before.objects);
    assert!(
        prumo_domain::layout::state(&reverted.project)
            .unwrap()
            .bindings
            .is_empty()
    );
    let replay = reopened
        .redo_transaction(TransactionHistoryRequest::new(
            &reverted.project,
            applied.receipt.command_id,
        ))
        .unwrap();
    assert_eq!(replay.project.objects, applied.project.objects);
    assert_eq!(reopened.read().unwrap(), replay.project);
}
