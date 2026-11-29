use egui_kittest::{Harness, kittest::Queryable};
use prumo_desktop::Desktop;
use prumo_domain::{
    Command, LengthUnit,
    view::{ViewCommand, ViewKind},
};
use prumo_ui::UiAction;

fn fixture(path: std::path::PathBuf) -> Desktop {
    let mut desktop = Desktop::new(path);
    desktop.dispatch(UiAction::command(Command::Create {
        name: "Fixture de vistas, sem cálculo".into(),
        units: LengthUnit::Metre,
    }));
    for (name, z) in [("Peça térrea", 0.), ("Peça elevada", 3.)] {
        desktop.dispatch(UiAction::command(Command::AddMember {
            expected_revision: desktop.project.as_ref().unwrap().revision,
            name: name.into(),
            start: [0., 0., z],
            end: [4., 0., z],
        }));
    }
    desktop
}

#[test]
fn keyboard_and_accessibility_tree_select_reveal_and_locate_same_identity() {
    let directory = tempfile::tempdir().unwrap();
    let desktop = fixture(directory.path().join("navigation.prumo"));
    let expected = desktop.project.as_ref().unwrap().objects[1].id;
    let initial = serde_json::to_value(&desktop.project).unwrap();
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1600., 2600.))
        .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
    harness.get_by_label("Árvore de objetos e seleção").focus();
    harness.run();
    harness.key_press(eframe::egui::Key::Enter);
    harness.run();
    harness.get_by_label("Próximo objeto").focus();
    harness.run();
    assert!(harness.get_by_label("Próximo objeto").is_focused());
    harness.key_press(eframe::egui::Key::Enter);
    harness.run();
    harness.key_press(eframe::egui::Key::Enter);
    harness.run();
    assert_eq!(
        harness.state().view.viewport.state.selected_id,
        Some(expected)
    );
    harness.get_by_label("Ocultar seleção").focus();
    harness.run();
    harness.key_press(eframe::egui::Key::Enter);
    harness.run();
    assert!(
        harness
            .state()
            .view
            .viewport
            .state
            .hidden_ids
            .contains(&expected)
    );
    harness.get_by_label("Localizar seleção").focus();
    harness.run();
    harness.key_press(eframe::egui::Key::Enter);
    harness.run();
    assert!(
        !harness
            .state()
            .view
            .viewport
            .state
            .hidden_ids
            .contains(&expected)
    );
    for label in ["Planta XY", "Corte XZ", "Modelo 3D"] {
        harness.get_by_label(label).click();
        harness.run();
        assert_eq!(
            harness.state().view.viewport.state.selected_id,
            Some(expected)
        );
        assert!(
            harness
                .query_by_label("Selecionado: Peça elevada")
                .is_some()
        );
    }
    assert_eq!(
        serde_json::to_value(&harness.state().project).unwrap(),
        initial
    );
}

#[test]
fn canvas_focus_has_keyboard_pan_and_textual_alternative() {
    let directory = tempfile::tempdir().unwrap();
    let mut desktop = fixture(directory.path().join("focus.prumo"));
    desktop.dispatch(UiAction::View(ViewCommand::SetView {
        view: ViewKind::Plan,
    }));
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1600., 2400.))
        .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
    let label = "Vista Planta XY. Seleção e navegação também disponíveis na lista de objetos.";
    harness.get_by_label(label).focus();
    harness.run();
    assert!(harness.get_by_label(label).is_focused());
    let before = harness.state().view.viewport.state.center_m;
    harness.key_press(eframe::egui::Key::ArrowRight);
    harness.run();
    assert_eq!(
        harness.state().view.viewport.state.center_m[0],
        before[0] + 1.
    );
    harness.key_press(eframe::egui::Key::Tab);
    harness.run();
    assert!(!harness.get_by_label(label).is_focused());
    assert!(
        harness
            .query_by_label("Árvore de objetos e seleção")
            .is_some()
    );
}

fn step_to_label(harness: &mut Harness<'_, Desktop>, label: &str, reverse: bool) {
    use eframe::egui::{Key, Modifiers};
    for _ in 0..96 {
        if harness
            .query_by_label(label)
            .is_some_and(|node| node.is_focused())
        {
            return;
        }
        if reverse {
            harness.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        } else {
            harness.key_press(Key::Tab);
        }
        harness.run();
    }
    panic!("Foco não alcançou {label:?} com a tecla Tab (reverso={reverse}).");
}

fn shape_contains(
    shape: &eframe::egui::Shape,
    condition: &impl Fn(&eframe::egui::Shape) -> bool,
) -> bool {
    condition(shape)
        || matches!(shape, eframe::egui::Shape::Vec(shapes) if shapes.iter().any(|s| shape_contains(s, condition)))
}

fn label_painted(harness: &Harness<'_, Desktop>, label: &str) -> bool {
    use eframe::egui::Shape;
    harness.output().shapes.iter().any(|clipped| {
        shape_contains(&clipped.shape, &|shape| {
            matches!(shape, Shape::Text(text) if text.galley.text() == label
                && clipped.clip_rect.contains_rect(text.visual_bounding_rect()))
        })
    })
}

fn assert_focus_ring_painted(harness: &Harness<'_, Desktop>, label: &str) {
    use eframe::egui::Shape;
    let node = harness.get_by_label(label);
    assert!(node.is_focused());
    let hit = node.rect();
    assert!(
        harness.output().shapes.iter().any(|clipped| {
            shape_contains(&clipped.shape, &|shape| {
                matches!(shape, Shape::Rect(background) if background.stroke.width > 0.0
                && background.stroke.color.a() != 0
                && background.rect.expand(2.0).contains_rect(hit)
                && hit.expand(3.0).contains_rect(background.rect)
                && clipped.clip_rect.contains_rect(background.rect))
            })
        }),
        "O contorno de foco de {label:?} não está na área pintada."
    );
}

#[test]
fn tab_keeps_selection_controls_painted_in_a_small_window_at_both_scales() {
    use eframe::egui::{self, Key};
    for (scale, high_contrast) in [(1.0, false), (1.5, true)] {
        let directory = tempfile::tempdir().unwrap();
        let mut desktop = fixture(directory.path().join("small-window.prumo"));
        let expected = desktop.project.as_ref().unwrap().objects[1].id;
        let before = desktop.project.clone();
        desktop.dispatch(UiAction::View(ViewCommand::SetPreferences {
            scale,
            high_contrast,
        }));
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1120., 780.))
            .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
        harness.run();
        assert_eq!(harness.output().pixels_per_point, scale as f32);
        assert!(
            label_painted(&harness, "Reabrir / atualizar"),
            "Cabeçalho recortado na escala {scale}."
        );

        let tree = "Árvore de objetos e seleção";
        step_to_label(&mut harness, tree, false);
        assert!(
            label_painted(&harness, tree),
            "Árvore recortada na escala {scale}."
        );
        harness.key_press(Key::Enter);
        harness.run();
        let elevated = "Peça elevada | Visível | Z 3.000 a 3.000 m";
        step_to_label(&mut harness, elevated, false);
        assert!(
            label_painted(&harness, elevated),
            "Peça recortada na escala {scale}."
        );
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(
            harness.state().view.viewport.state.selected_id,
            Some(expected)
        );

        let hide = "Ocultar seleção";
        step_to_label(&mut harness, hide, false);
        assert!(
            label_painted(&harness, hide),
            "Ocultar recortado na escala {scale}."
        );
        assert_focus_ring_painted(&harness, hide);
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            harness
                .state()
                .view
                .viewport
                .state
                .hidden_ids
                .contains(&expected)
        );

        let hidden = "Selecionado: Peça elevada | Oculto pelo usuário | Z 3.000 a 3.000 m";
        step_to_label(&mut harness, hidden, true);
        assert!(
            label_painted(&harness, hidden),
            "Peça oculta recortada na escala {scale}."
        );
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            !harness
                .state()
                .view
                .viewport
                .state
                .hidden_ids
                .contains(&expected)
        );
        assert_eq!(harness.state().project, before);
    }
}

#[test]
fn the_object_list_follows_tab_without_taking_over_manual_scroll() {
    use eframe::egui::{self, Event, Key, Modifiers, MouseWheelUnit};
    let directory = tempfile::tempdir().unwrap();
    let mut desktop = fixture(directory.path().join("scrollable-list.prumo"));
    for n in 1..=14 {
        desktop.dispatch(UiAction::command(Command::AddMember {
            expected_revision: desktop.project.as_ref().unwrap().revision,
            name: format!("Complemento {n:02}"),
            start: [0., 1., f64::from(n)],
            end: [4., 1., f64::from(n)],
        }));
    }
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1120., 780.))
        .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
    step_to_label(&mut harness, "Árvore de objetos e seleção", false);
    harness.key_press(Key::Enter);
    harness.run();
    let final_row = "Complemento 14 | Visível | Z 14.000 a 14.000 m";
    step_to_label(&mut harness, final_row, false);
    assert!(label_painted(&harness, final_row));

    // Roda sobre a barra principal, fora da lista interna; o foco não muda.
    harness.event(Event::PointerMoved(egui::pos2(90., 400.)));
    harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: egui::vec2(0., 1500.),
        modifiers: Modifiers::default(),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    harness.run();
    for _ in 0..8 {
        harness.step();
    }
    assert!(harness.get_by_label(final_row).is_focused());
    assert!(
        !label_painted(&harness, final_row),
        "O teclado não deve desfazer a rolagem com a roda."
    );
    let previous = "Complemento 13 | Visível | Z 13.000 a 13.000 m";
    step_to_label(&mut harness, previous, true);
    assert!(
        label_painted(&harness, previous),
        "Shift+Tab deve revelar a linha de novo."
    );
}

#[test]
fn keyboard_pan_uses_focused_section_when_three_views_are_shown() {
    let directory = tempfile::tempdir().unwrap();
    let mut desktop = fixture(directory.path().join("three-views.prumo"));
    desktop.view.viewport.three_views = true;
    desktop.dispatch(UiAction::View(ViewCommand::SetView {
        view: ViewKind::ThreeD,
    }));
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(1600., 2800.))
        .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
    harness
        .get_by_label("Vista Corte XZ. Seleção e navegação também disponíveis na lista de objetos.")
        .focus();
    harness.run();
    let before = harness.state().view.viewport.state.center_m;
    harness.key_press(eframe::egui::Key::ArrowUp);
    harness.run();
    assert_eq!(
        harness.state().view.viewport.state.center_m,
        [before[0], before[1], before[2] + 1.0]
    );
}

#[test]
fn high_contrast_scaling_and_graphics_recovery_keep_project_operable() {
    let directory = tempfile::tempdir().unwrap();
    let mut desktop = fixture(directory.path().join("recovery.prumo"));
    let id = desktop.project.as_ref().unwrap().objects[0].id;
    desktop.dispatch(UiAction::View(ViewCommand::Select {
        object_id: id,
        reveal: true,
    }));
    desktop.dispatch(UiAction::View(ViewCommand::SetPreferences {
        scale: 1.5,
        high_contrast: true,
    }));
    desktop.dispatch(UiAction::View(ViewCommand::GraphicsUnavailable {
        reason: "Interrupção de renderização injetada pelo ensaio".into(),
    }));
    let before = serde_json::to_value(&desktop.project).unwrap();
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(2400., 3000.))
        .build_ui_state(|ui, desktop| desktop.render(ui), desktop);
    assert!(
        harness
            .query_by_label("Vista gráfica indisponível")
            .is_some()
    );
    harness.get_by_label("Restaurar vista").click();
    harness.run();
    assert!(
        harness
            .state()
            .view
            .viewport
            .state
            .graphics_failure
            .is_none()
    );
    assert_eq!(harness.state().view.viewport.state.selected_id, Some(id));
    assert_eq!(
        serde_json::to_value(&harness.state().project).unwrap(),
        before
    );
    let frame = harness
        .state()
        .view
        .viewport
        .state
        .frame(
            harness.state().project.as_ref().unwrap(),
            ViewKind::ThreeD,
            700.,
            400.,
        )
        .unwrap();
    assert!(
        frame
            .segments
            .iter()
            .any(|s| s.selected && s.object_id == id)
    );
    assert!(harness.output().shapes.len() > 20);
}
