//! Reusable Rust UI. It emits domain commands and never owns project persistence.
#![forbid(unsafe_code)]

use egui::{Color32, Id, Rect, RichText, Vec2};
use prumo_domain::{Command, LengthUnit, Project};
mod registry;
pub use registry::RegistryView;
mod components;
pub use components::ComponentView;
mod model;
mod numeric;
pub use model::{ModelTab, SemanticView};
mod storage;
pub use storage::StorageView;
mod transactions;
pub use transactions::TransactionView;
mod geometry;
pub use geometry::GeometryView;
mod catalogue;
pub use catalogue::CatalogueView;
mod viewport;
pub use viewport::ViewportView;
pub mod analysis;
pub mod assemblies;
pub mod design;
pub mod framing;
pub mod ifc;
pub mod layout;
pub mod mechanics;
pub mod nonlinear;
pub mod patterns;
pub mod references;
pub mod results;
pub mod review;
pub mod surfaces;
use analysis::AnalysisPanel;
use assemblies::AssemblyPanel;
use framing::FramingPanel;
use ifc::IfcPanel;
use layout::LayoutPanel;
use mechanics::MechanicsPanel;
use patterns::PatternsPanel;
use references::ReferencePanel;
use review::ReviewPanel;
use surfaces::SurfacePanel;

fn keyboard_reveal_active(ui: &egui::Ui) -> bool {
    use egui::{Event, Key};
    let (key, manual) = ui.input(|input| {
        let key = input.events.iter().any(|event| {
            matches!(
                event,
                Event::Key {
                    key: Key::Tab | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft
                        | Key::ArrowRight | Key::Enter | Key::Space,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.alt && !modifiers.ctrl && !modifiers.command
            )
        });
        let manual = !input.focused
            || input.pointer.any_down()
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::MouseWheel { .. } | Event::PointerButton { .. } | Event::Touch { .. }
                )
            });
        (key, manual)
    });
    let id = ui.scope_id().with("prumo-last-keyboard-reveal");
    let frame = ui.ctx().cumulative_frame_nr();
    let active = ui.data_mut(|data| {
        if manual {
            data.remove::<u64>(id);
        } else if key {
            data.insert_temp(id, frame);
        }
        // Shift+Tab and directional focus can settle on the next frame.
        // Nested lists can need another frame to reveal the focused row.
        data.get_temp::<u64>(id)
            .is_some_and(|last| frame.saturating_sub(last) <= 3)
    });
    if key && !manual {
        ui.ctx().request_repaint();
    }
    active
}

fn reveal_vertically(ui: &egui::Ui, rect: Rect) {
    let visible = ui.clip_rect().shrink2(egui::vec2(0.0, 4.0));
    if !visible.is_positive() || !rect.is_positive() {
        return;
    }
    // For a widget taller than the viewport, show its leading edge.
    let bottom = rect.bottom().min(rect.top() + visible.height());
    let delta = if rect.top() < visible.top() {
        visible.top() - rect.top()
    } else if bottom > visible.bottom() {
        visible.bottom() - bottom
    } else {
        return;
    };
    ui.scroll_with_delta_animation(egui::vec2(0.0, delta), egui::style::ScrollAnimation::none());
}

#[derive(Debug)]
pub enum UiAction {
    View(prumo_domain::view::ViewCommand),
    ExportWebProject,
    RefreshTransactions,
    PreviewTransaction(Box<prumo_domain::transactions::TransactionRequest>),
    ApplyTransaction(String),
    UndoTransaction(Box<prumo_domain::transactions::TransactionHistoryRequest>),
    RedoTransaction(Box<prumo_domain::transactions::TransactionHistoryRequest>),
    InspectGeometry(prumo_domain::geometry::GeometryFilter),
    PreviewGeometry(Vec<prumo_domain::geometry::GeometryRepair>),
    InspectFace(prumo_domain::geometry::FaceInput),
    RunVerification,
    AnalyseCatalogueSection(uuid::Uuid),
    InspectCatalogueMaterial(
        uuid::Uuid,
        std::collections::BTreeMap<
            prumo_domain::catalogue::PhysicalQuantity,
            prumo_domain::catalogue::PhysicalValue,
        >,
    ),
    /// Host reads the IFC file chosen on the local computer (PRU-018).
    LoadIfcFile(String),
    Open(String),
    Refresh,
    RefreshRegistry,
    RefreshModel,
    RefreshStorage,
    AssessCapability(String),
    RunQualification,
    CancelQualification,
    RunAnalysis(Box<analysis::AnalysisRequest>),
    /// PRU-027: análise não linear física pelo mesmo serviço do MCP.
    RunNonlinearAnalysis(nonlinear::NonlinearRequest),
    RunDesign(design::DesignRunRequest),
    PreviewWind(uuid::Uuid),
    /// Consulta de `prumo.results.explore`, em JSON.
    ExploreResults(serde_json::Value),
    CancelAnalysis,
    Command(Box<Command>),
    /// PRU-017: the host reads the chosen local file and imports it.
    ImportReference(Box<references::ReferenceImportRequest>),
    Storage(Box<prumo_domain::storage::StorageAction>),
}

impl UiAction {
    pub fn command(command: Command) -> Self {
        Self::Command(Box::new(command))
    }
}

pub struct ProjectView {
    pub viewport: ViewportView,
    pub layout: LayoutPanel,
    pub framing: FramingPanel,
    pub surfaces: SurfacePanel,
    pub assemblies: AssemblyPanel,
    pub mechanics: MechanicsPanel,
    pub patterns: PatternsPanel,
    pub review: ReviewPanel,
    pub references: ReferencePanel,
    pub ifc: IfcPanel,
    pub analysis: AnalysisPanel,
    pub nonlinear: nonlinear::NonlinearPanel,
    pub design: design::DesignPanel,
    pub results: results::ResultsPanel,
    pub transactions: TransactionView,
    pub geometry: GeometryView,
    pub catalogue: CatalogueView,
    pub storage: StorageView,
    pub model: SemanticView,
    pub components: ComponentView,
    pub registry: RegistryView,
    pub path: String,
    pub project_name: String,
    pub member_name: String,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub units: LengthUnit,
    pub environment_name: String,
    pub notice: String,
    pub is_error: bool,
    pub isometric: bool,
    pub selected_path: String,
}

impl Default for ProjectView {
    fn default() -> Self {
        Self {
            viewport: ViewportView::default(),
            layout: LayoutPanel::default(),
            framing: FramingPanel::default(),
            surfaces: SurfacePanel::default(),
            assemblies: AssemblyPanel::default(),
            mechanics: MechanicsPanel::default(),
            patterns: PatternsPanel::default(),
            review: ReviewPanel::default(),
            references: ReferencePanel::default(),
            ifc: IfcPanel::default(),
            analysis: AnalysisPanel::default(),
            nonlinear: nonlinear::NonlinearPanel::default(),
            design: design::DesignPanel::default(),
            results: results::ResultsPanel::default(),
            transactions: TransactionView::default(),
            geometry: GeometryView::default(),
            catalogue: CatalogueView::default(),
            storage: StorageView::default(),
            model: SemanticView::default(),
            components: ComponentView::default(),
            registry: RegistryView::default(),
            path: "meu-projeto.prumo".into(),
            project_name: "Meu primeiro projeto".into(),
            member_name: "Viga 01".into(),
            start: [0.0, 0.0, 0.0],
            end: [4.0, 0.0, 0.0],
            units: LengthUnit::Metre,
            environment_name: "Ambiente 01".into(),
            notice: "Escolha o arquivo e crie ou abra um projeto.".into(),
            is_error: false,
            isometric: true,
            selected_path: String::new(),
        }
    }
}

impl ProjectView {
    pub fn report(&mut self, message: impl Into<String>, is_error: bool) {
        self.notice = message.into();
        self.is_error = is_error;
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: Option<&Project>) -> Vec<UiAction> {
        ui.ctx().set_zoom_factor(self.viewport.state.scale as f32);
        if self.viewport.state.high_contrast {
            let mut visuals = egui::Visuals::dark();
            visuals.override_text_color = Some(Color32::WHITE);
            visuals.panel_fill = Color32::BLACK;
            visuals.window_fill = Color32::BLACK;
            visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, Color32::WHITE);
            visuals.widgets.active.bg_stroke = egui::Stroke::new(3.0, Color32::YELLOW);
            visuals.widgets.hovered.bg_stroke = egui::Stroke::new(2.0, Color32::WHITE);
            visuals.selection.stroke = egui::Stroke::new(3.0, Color32::YELLOW);
            ui.ctx().set_visuals(visuals);
        } else {
            ui.ctx().set_visuals(egui::Visuals::dark());
        }
        let mut actions = Vec::new();
        let reveal_focus = keyboard_reveal_active(ui);
        let teal = Color32::from_rgb(33, 193, 164);
        ui.spacing_mut().item_spacing = Vec2::new(12.0, 10.0);
        ui.horizontal(|ui| {
            ui.heading(RichText::new("PRUMO").size(29.0).color(teal));
            ui.add_space(16.0);
            ui.label(RichText::new("Um modelo. Suas decisões.").size(17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label("VERSÃO DE DESENVOLVIMENTO");
            });
        });
        ui.separator();
        let path_width = (ui.available_width() * 0.54).clamp(140.0, 480.0);
        let fixed_header = ui
            .horizontal_wrapped(|ui| {
                let label = ui.label("Arquivo local");
                let path = ui
                    .add(egui::TextEdit::singleline(&mut self.path).desired_width(path_width))
                    .labelled_by(label.id);
                if path.changed() {
                    self.storage.clear_confirmations();
                }
                let open = ui.button("Abrir arquivo");
                if open.clicked() {
                    actions.push(UiAction::Open(self.path.clone()));
                }
                let refresh = ui.add_enabled(
                    !self.selected_path.is_empty(),
                    egui::Button::new("Reabrir / atualizar"),
                );
                if refresh.clicked() {
                    actions.push(UiAction::Refresh);
                }
                [path.id, open.id, refresh.id]
            })
            .inner;
        ui.label(
            RichText::new(
                "Modelagem BIM disponível. Análise linear em qualificação; dimensionamento não disponível.",
            )
            .color(Color32::from_rgb(244, 198, 105)),
        );
        let color = if self.is_error {
            Color32::from_rgb(255, 145, 145)
        } else {
            teal
        };
        ui.label(
            RichText::new(if self.is_error {
                format!("Erro: {}", self.notice)
            } else {
                self.notice.clone()
            })
            .color(color),
        );
        let selected = self.path == self.selected_path;
        if !selected {
            ui.colored_label(Color32::YELLOW, "O caminho foi alterado. Clique em Abrir arquivo para selecioná-lo antes de editar.");
            ui.label(format!("Projeto carregado: {}", self.selected_path));
        }
        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut list_focus: Option<(Id, Rect)> = None;
            ui.add_enabled_ui(selected, |ui| self.storage.show(ui,&mut actions));
            ui.separator();
            if let Some(project) = project {
                ui.add_enabled_ui(selected, |ui| self.transactions.show(ui,project,&mut actions));
                ui.add_enabled_ui(selected, |ui| self.geometry.show(ui,project,&mut actions));
                ui.add_enabled_ui(selected, |ui| self.catalogue.show(ui,project,&mut actions));
                ui.add_enabled_ui(selected, |ui| self.components.show(ui,&mut actions));
                ui.separator();
                ui.add_enabled_ui(selected, |ui| self.registry.show(ui, project, &mut actions));
                ui.separator();
                ui.add_enabled_ui(selected, |ui| self.project_controls(ui, project, &mut actions));
                ui.separator();
                ui.columns(2, |columns| {
                    columns[0].add_enabled_ui(selected, |ui| self.member_form(ui, project, &mut actions));
                    list_focus = self.viewport.show_with_keyboard_reveal(
                        &mut columns[1], project, &mut actions, reveal_focus,
                    );
                    self.viewport.diagnostics(&mut columns[1], project, self.geometry.report.as_ref(), &mut actions);
                });
                ui.separator();
                ui.add_enabled_ui(selected, |ui| self.references.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.layout.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.framing.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.surfaces.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.assemblies.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.mechanics.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.patterns.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.review.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.ifc.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.analysis.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.nonlinear.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.design.show(ui, project, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.results.show(ui, &mut actions));
                ui.add_enabled_ui(selected, |ui| self.model.show(ui, project, &mut actions));
                ui.separator();
                ui.heading("Objetos do projeto");
                ui.label("Identidades físicas e analíticas são distintas e ligadas explicitamente. Nenhuma peça está dimensionada.");
                egui::Grid::new("objects").striped(true).min_col_width(130.0).show(ui, |ui| {
                    ui.strong("Peça"); ui.strong("Comprimento"); ui.strong("Estado"); ui.end_row();
                    for object in &project.objects {
                        let length = object.length_m();
                        let analytical: Vec<_> = project.model.links.iter().filter(|link|link.physical_id==object.id).map(|link|link.analytical_id.to_string()).collect();
                        ui.label(&object.name).on_hover_text(format!("Físico: {}\nAnalíticos: {}", object.id, if analytical.is_empty(){"Sem vínculo".into()}else{analytical.join(", ")}));
                        ui.label(format!("{length:.3} m"));
                        ui.label(if object.role == prumo_domain::model::PhysicalRole::VisualOnly {"Somente visual"} else {"Modelado, não calculado"}); ui.end_row();
                    }
                });
                if project.objects.is_empty() { ui.label("Adicione a primeira peça pelas coordenadas acima."); }
                ui.separator();
                ui.collapsing("Identidades e histórico", |ui| {
                    ui.label(format!("Projeto: {}", project.id));
                    ui.label(format!("Revisão: {} | Unidade: {:?}", project.revision, project.units));
                    for change in &project.history { ui.label(format!("{change:?}")); }
                });
            } else if self.storage.can_create() {
                ui.add_space(20.0);
                ui.heading("Comece pelo seu projeto");
                ui.label("Defina o nome e a unidade. As alterações são salvas a cada operação.");
                let label = ui.label("Nome do projeto");
                ui.add(egui::TextEdit::singleline(&mut self.project_name).desired_width(380.0)).labelled_by(label.id);
                units_selector(ui, &mut self.units);
                if ui.button("Criar projeto").clicked() {
                    actions.push(UiAction::command(Command::Create { name: self.project_name.clone(), units: self.units }));
                }
            } else if self.storage.status.as_ref().is_some_and(|status| matches!(status.state,prumo_domain::storage::StorageState::Ready|prumo_domain::storage::StorageState::Legacy)) {
                ui.heading("Reabra o projeto para continuar");
                ui.label("O diagnóstico corresponde ao arquivo atual. Use Reabrir / atualizar para carregar seu modelo antes de editar.");
            } else {
                ui.heading("O arquivo selecionado não pode ser aberto");
                ui.label("Confira o diagnóstico e as cópias disponíveis acima. Para iniciar outro projeto, selecione outro arquivo local.");
            }
            if reveal_focus
                && let Some(id) = ui.memory(|memory| memory.focused())
                && !fixed_header.contains(&id)
                && let Some(response) = ui.ctx().read_response(id)
                && response.layer_id == ui.layer_id()
            {
                let target = list_focus
                    .filter(|(list_id, _)| *list_id == id)
                    .map_or(response.rect, |(_, rect)| rect);
                reveal_vertically(ui, target);
            }
        });
        actions
    }

    fn project_controls(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        actions: &mut Vec<UiAction>,
    ) {
        ui.horizontal(|ui| {
            ui.heading(&project.name);
            ui.label(format!("Revisão {}", project.revision));
            ui.label("Salvo neste computador");
        });
        ui.collapsing("Nome e ambientes", |ui| {
            ui.horizontal(|ui| {
                let label = ui.label("Nome do projeto");
                ui.text_edit_singleline(&mut self.project_name)
                    .labelled_by(label.id);
                if ui.button("Renomear projeto").clicked() {
                    actions.push(UiAction::command(Command::RenameProject {
                        expected_revision: project.revision,
                        name: self.project_name.clone(),
                    }));
                }
            });
            ui.horizontal(|ui| {
                let label = ui.label("Ambiente");
                ui.text_edit_singleline(&mut self.environment_name)
                    .labelled_by(label.id);
                if ui.button("Adicionar ambiente").clicked() {
                    actions.push(UiAction::command(Command::AddEnvironment {
                        expected_revision: project.revision,
                        name: self.environment_name.clone(),
                    }));
                }
            });
            for environment in &project.environments {
                ui.label(&environment.name);
            }
        });
    }

    fn member_form(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.heading("Adicionar peça");
        ui.label("Barra física com eixo analítico associado");
        ui.horizontal(|ui| {
            let label = ui.label("Nome da peça");
            ui.text_edit_singleline(&mut self.member_name)
                .labelled_by(label.id);
        });
        ui.label(format!("Coordenadas em {}", unit_label(project.units)));
        numeric::begin(ui);
        numeric::context(ui, format!("{}:quick-member", project.id));
        coordinates(ui, "Início", &mut self.start);
        coordinates(ui, "Fim", &mut self.end);
        let invalid = numeric::errors(ui);
        if !invalid.is_empty() {
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("Corrija os campos numéricos: {}.", invalid.join(", ")),
            );
        }
        if ui
            .add_enabled(
                invalid.is_empty(),
                egui::Button::new("Adicionar peça e salvar"),
            )
            .clicked()
        {
            actions.push(UiAction::command(Command::AddMember {
                expected_revision: project.revision,
                name: self.member_name.clone(),
                start: self.start,
                end: self.end,
            }));
        }
        ui.label("As coordenadas podem ser preenchidas pelo teclado. Um cruzamento no desenho não cria conexão de engenharia.");
    }
}

fn unit_label(unit: LengthUnit) -> &'static str {
    match unit {
        LengthUnit::Metre => "metros",
        LengthUnit::Centimetre => "centímetros",
        LengthUnit::Millimetre => "milímetros",
    }
}

fn units_selector(ui: &mut egui::Ui, unit: &mut LengthUnit) {
    ui.horizontal(|ui| {
        ui.label("Unidade de entrada");
        for candidate in [
            LengthUnit::Metre,
            LengthUnit::Centimetre,
            LengthUnit::Millimetre,
        ] {
            ui.selectable_value(unit, candidate, unit_label(candidate));
        }
    });
}

fn coordinates(ui: &mut egui::Ui, label: &str, point: &mut [f64; 3]) {
    ui.columns(3, |columns| {
        for (index, (axis, value)) in ["X", "Y", "Z"].into_iter().zip(point).enumerate() {
            numeric::field(&mut columns[index], &format!("{label} {axis}"), value);
        }
    });
}
