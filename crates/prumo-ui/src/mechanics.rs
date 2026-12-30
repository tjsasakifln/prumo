//! PRU-016: supports, end releases, springs and rigid links with visible degrees.
//! The panel emits the shared `edit_mechanics` command; the domain validates it.
use crate::UiAction;
use crate::layout::{choose, number, text_field};
use prumo_domain::mechanics::{
    self, ContactSense, DiaphragmInput, DiaphragmKind, Dof, DofState, EndCondition,
    HypothesisTemplate, MechanicsEdit, MemberEnd, OneWayBehavior, OneWayMemberInput, ReleaseInput,
    RestraintFrame, RigidLinkInput, Severity, SlabInPlane, SpringStiffness, SpringUnit,
    SupportCondition, SupportInput,
};
use prumo_domain::{Command, Project, model::ModelEdit};
use uuid::Uuid;

const SUPPORT_KINDS: [&str; 4] = ["Livre", "Fixo", "Mola", "Unilateral"];
const ONE_WAY_KINDS: [&str; 3] = [
    "Tirante (só tração)",
    "Escora (só compressão)",
    "Cabo protendido",
];
const END_KINDS: [&str; 3] = ["Contínuo", "Liberado", "Mola"];

pub struct MechanicsPanel {
    pub node: Option<Uuid>,
    pub support_name: String,
    pub support_kinds: [usize; 6],
    pub support_values: [String; 6],
    pub support_angle: String,
    pub support_justification: String,
    pub support_template: HypothesisTemplate,
    pub member: Option<Uuid>,
    pub release_end: MemberEnd,
    pub release_kinds: [usize; 6],
    pub release_values: [String; 6],
    pub release_justification: String,
    pub link_master: Option<Uuid>,
    pub link_slave: Option<Uuid>,
    pub link_justification: String,
    /// PRU-022: tirante, escora ou cabo.
    pub one_way_member: Option<Uuid>,
    pub one_way_kind: usize,
    pub one_way_pretension_kn: String,
    pub one_way_justification: String,
    /// PRU-024: diafragma do pavimento na cota do nó mestre.
    pub diaphragm_master: Option<Uuid>,
    pub diaphragm_kind: DiaphragmKind,
    pub diaphragm_name: String,
    pub diaphragm_thickness: String,
    pub diaphragm_openings: String,
    pub diaphragm_material: Option<Uuid>,
    pub diaphragm_justification: String,
    pub message: String,
}

impl Default for MechanicsPanel {
    fn default() -> Self {
        Self {
            node: None,
            support_name: "Apoio".into(),
            support_kinds: [1; 6],
            support_values: Default::default(),
            support_angle: "0".into(),
            support_justification: String::new(),
            support_template: HypothesisTemplate::Fixed,
            member: None,
            release_end: MemberEnd::Start,
            release_kinds: [0, 0, 0, 0, 1, 1],
            release_values: Default::default(),
            release_justification: String::new(),
            link_master: None,
            link_slave: None,
            link_justification: String::new(),
            one_way_member: None,
            one_way_kind: 0,
            one_way_pretension_kn: "0".into(),
            one_way_justification: String::new(),
            diaphragm_master: None,
            diaphragm_kind: DiaphragmKind::Rigid,
            diaphragm_name: "Diafragma".into(),
            diaphragm_thickness: String::new(),
            diaphragm_openings: "0".into(),
            diaphragm_material: None,
            diaphragm_justification: String::new(),
            message: String::new(),
        }
    }
}

fn stiffness(dof: Dof, value: &str) -> Result<SpringStiffness, String> {
    let value = number(value)?;
    Ok(SpringStiffness {
        value,
        unit: if dof.is_rotation() {
            SpringUnit::KilonewtonMetrePerRadian
        } else {
            SpringUnit::KilonewtonPerMetre
        },
    })
}

fn submit(project: &Project, command: MechanicsEdit, actions: &mut Vec<UiAction>) {
    actions.push(UiAction::command(Command::EditModel {
        expected_revision: project.revision,
        edit: ModelEdit::EditMechanics { command },
    }));
}

fn state_label(state: &DofState) -> String {
    match state {
        DofState::Inactive {} => "—".into(),
        DofState::Free {} => "livre".into(),
        DofState::Restrained {} => "fixo".into(),
        DofState::Spring { stiffness_si, unit } => format!("mola {stiffness_si:.4e} {unit}"),
        DofState::Unilateral { prevents } => format!(
            "unilateral ({})",
            if *prevents == ContactSense::Negative {
                "impede −"
            } else {
                "impede +"
            }
        ),
        DofState::Coupled { .. } => "acoplado".into(),
    }
}

/// Tolerância de cota para reunir os nós do pavimento do mestre (m).
const LEVEL_TOLERANCE_M: f64 = 1.0e-6;

impl MechanicsPanel {
    /// Diafragma com todos os nós analíticos na cota do mestre.
    fn diaphragm_input(&self, project: &Project) -> Result<DiaphragmInput, String> {
        let master = self
            .diaphragm_master
            .ok_or("Selecione o nó mestre do diafragma.")?;
        let z = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.id == master)
            .ok_or("Nó mestre inexistente.")?
            .position_m
            .as_array()[2];
        let node_ids: Vec<Uuid> = project
            .model
            .analytical_nodes
            .iter()
            .filter(|n| {
                n.id != master && (n.position_m.as_array()[2] - z).abs() <= LEVEL_TOLERANCE_M
            })
            .map(|n| n.id)
            .collect();
        if node_ids.is_empty() {
            return Err("Não há outros nós na cota do mestre.".into());
        }
        let slab = if self.diaphragm_thickness.trim().is_empty() {
            None
        } else {
            Some(SlabInPlane {
                thickness_m: number(&self.diaphragm_thickness)?,
                material_id: self
                    .diaphragm_material
                    .ok_or("Selecione o material da laje.")?,
                opening_ratio: number(&self.diaphragm_openings)?,
            })
        };
        Ok(DiaphragmInput {
            name: self.diaphragm_name.clone(),
            kind: self.diaphragm_kind,
            master_node_id: master,
            node_ids,
            slab,
            mass_centre: None,
            justification: self.diaphragm_justification.clone(),
        })
    }

    fn apply_template(&mut self, template: HypothesisTemplate) {
        self.support_template = template;
        if let Some(conditions) = mechanics::support_template(template) {
            for (kind, condition) in self.support_kinds.iter_mut().zip(conditions) {
                *kind = usize::from(condition.restrains());
            }
        }
    }

    fn support_input(&self) -> Result<SupportInput, String> {
        let node_id = self.node.ok_or("Selecione o nó do apoio.")?;
        let mut conditions = [SupportCondition::Free {}; 6];
        for dof in Dof::ALL {
            let i = dof.index();
            conditions[i] = match self.support_kinds[i] {
                0 => SupportCondition::Free {},
                1 => SupportCondition::Fixed {},
                2 => SupportCondition::Spring {
                    stiffness: stiffness(dof, &self.support_values[i])
                        .map_err(|e| format!("{}: {e}", dof.label()))?,
                },
                _ => SupportCondition::Unilateral {
                    prevents: ContactSense::Negative,
                    stiffness: None,
                },
            };
        }
        let frame = RestraintFrame::from_angles(number(&self.support_angle)?, 0.0)
            .map_err(|e| e.to_string())?;
        Ok(SupportInput {
            name: self.support_name.clone(),
            node_id,
            frame,
            conditions,
            template: self.support_template,
            justification: self.support_justification.clone(),
        })
    }

    fn release_input(&self) -> Result<ReleaseInput, String> {
        let member_id = self.member.ok_or("Selecione a barra.")?;
        let mut conditions = [EndCondition::Continuous {}; 6];
        for dof in Dof::ALL {
            let i = dof.index();
            conditions[i] = match self.release_kinds[i] {
                0 => EndCondition::Continuous {},
                1 => EndCondition::Released {},
                _ => EndCondition::Spring {
                    stiffness: stiffness(dof, &self.release_values[i])
                        .map_err(|e| format!("{}: {e}", dof.label()))?,
                },
            };
        }
        let template = if conditions
            .iter()
            .any(|c| matches!(c, EndCondition::Spring { .. }))
        {
            HypothesisTemplate::SemiRigid
        } else {
            HypothesisTemplate::Hinge
        };
        Ok(ReleaseInput {
            member_id,
            end: self.release_end,
            conditions,
            template,
            justification: self.release_justification.clone(),
        })
    }

    fn one_way_input(&self) -> Result<OneWayMemberInput, String> {
        Ok(OneWayMemberInput {
            member_id: self
                .one_way_member
                .ok_or("Selecione a barra de um só sentido.")?,
            behavior: match self.one_way_kind {
                0 => OneWayBehavior::TensionOnly {},
                1 => OneWayBehavior::CompressionOnly {},
                _ => OneWayBehavior::Cable {
                    pretension_n: number(&self.one_way_pretension_kn)? * 1.0e3,
                },
            },
            justification: self.one_way_justification.clone(),
        })
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Apoios, liberações e molas", |ui| {
            ui.label("Cada hipótese é explícita, com unidade, eixo e justificativa. O Prumo não acrescenta rigidez para esconder mecanismo; nada aqui é cálculo.");
            let report = match mechanics::analyse(project) { Ok(report) => report, Err(error) => { ui.label(error.to_string()); return; } };
            let nodes: Vec<_> = project.model.analytical_nodes.iter().map(|n| (n.id, n.name.clone())).collect();
            let members: Vec<_> = project.model.analytical_members.iter().map(|m| (m.id, m.name.clone())).collect();
            ui.collapsing("Biblioteca de hipóteses", |ui| {
                for item in &report.library {
                    ui.label(format!("{} {} ({}): {} {}", item.symbol, item.title, item.applies_to, item.description, item.justification_prompt));
                }
            });
            ui.strong("Graus de liberdade por nó (ux uy uz rx ry rz)");
            egui::Grid::new("mechanics-dofs").striped(true).show(ui, |ui| {
                ui.strong("Nó");
                for dof in Dof::ALL { ui.strong(dof.label()); }
                ui.end_row();
                for node in &report.nodes {
                    ui.label(format!("Nó {}", node.name));
                    for entry in &node.dofs { ui.label(state_label(&entry.state)); }
                    ui.end_row();
                }
            });
            let c = &report.counts;
            ui.label(format!("Ativos {} | fixos {} | molas {} | unilaterais {} | acoplados {} | livres {} | extremidades liberadas {} | parciais {}",
                c.active, c.restrained, c.springs, c.unilateral, c.coupled, c.free, c.released_member_end_dofs, c.partial_member_end_dofs));
            if report.diagnostics.is_empty() {
                ui.label("Nenhum mecanismo local identificado. A estabilidade global depende do solver.");
            }
            for diagnostic in &report.diagnostics {
                let prefix = match diagnostic.severity { Severity::Error => "Impedimento", Severity::Warning => "Atenção", Severity::Information => "Informação" };
                ui.label(format!("{prefix}: {} {}", diagnostic.message, diagnostic.suggestion));
            }
            let state = mechanics::state(project).unwrap_or_default();
            ui.separator();
            ui.strong("Apoio em nó");
            choose(ui, "Nó do apoio", &mut self.node, &nodes, "Selecione");
            ui.horizontal_wrapped(|ui| {
                for (template, label) in [(HypothesisTemplate::Fixed, "Modelo engaste"), (HypothesisTemplate::Pinned, "Modelo articulação"), (HypothesisTemplate::Roller, "Modelo apoio móvel"), (HypothesisTemplate::ElasticSpring, "Modelo apoio elástico"), (HypothesisTemplate::Custom, "Modelo personalizado")] {
                    if ui.button(label).clicked() { self.apply_template(template); }
                }
            });
            text_field(ui, "Nome do apoio", &mut self.support_name);
            for dof in Dof::ALL {
                let i = dof.index();
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label(format!("Apoio {}", dof.label()))
                        .selected_text(SUPPORT_KINDS[self.support_kinds[i]])
                        .show_ui(ui, |ui| { for (k, label) in SUPPORT_KINDS.iter().enumerate() { ui.selectable_value(&mut self.support_kinds[i], k, *label); } });
                    if self.support_kinds[i] == 2 {
                        text_field(ui, &format!("Rigidez apoio {} ({})", dof.label(), if dof.is_rotation() { "kN·m/rad" } else { "kN/m" }), &mut self.support_values[i]);
                    }
                });
            }
            text_field(ui, "Rotação do apoio em torno de Z (graus)", &mut self.support_angle);
            text_field(ui, "Justificativa do apoio", &mut self.support_justification);
            if ui.button("Aplicar apoio").clicked() {
                match self.support_input() {
                    Ok(support) => {
                        let id = state.supports.iter().find(|s| Some(s.spec.node_id) == self.node).map_or_else(Uuid::new_v4, |s| s.id);
                        submit(project, MechanicsEdit::PutSupport { id, support }, actions);
                        self.message.clear();
                    }
                    Err(error) => self.message = error,
                }
            }
            ui.separator();
            ui.strong("Liberação ou ligação semirrígida de extremidade (eixos locais)");
            choose(ui, "Barra liberada", &mut self.member, &members, "Selecione");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.release_end, MemberEnd::Start, "Extremidade inicial");
                ui.radio_value(&mut self.release_end, MemberEnd::End, "Extremidade final");
            });
            for dof in Dof::ALL {
                let i = dof.index();
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label(format!("Extremidade {}", dof.label()))
                        .selected_text(END_KINDS[self.release_kinds[i]])
                        .show_ui(ui, |ui| { for (k, label) in END_KINDS.iter().enumerate() { ui.selectable_value(&mut self.release_kinds[i], k, *label); } });
                    if self.release_kinds[i] == 2 {
                        text_field(ui, &format!("Rigidez extremidade {} ({})", dof.label(), if dof.is_rotation() { "kN·m/rad" } else { "kN/m" }), &mut self.release_values[i]);
                    }
                });
            }
            text_field(ui, "Justificativa da liberação", &mut self.release_justification);
            if ui.button("Aplicar liberação").clicked() {
                match self.release_input() {
                    Ok(release) => {
                        let id = state.releases.iter().find(|r| Some(r.spec.member_id) == self.member && r.spec.end == self.release_end).map_or_else(Uuid::new_v4, |r| r.id);
                        submit(project, MechanicsEdit::PutRelease { id, release }, actions);
                        self.message.clear();
                    }
                    Err(error) => self.message = error,
                }
            }
            ui.separator();
            ui.strong("Barra de um só sentido: tirante, escora ou cabo");
            ui.label("A análise linear recusa estas barras; calcule com a segunda ordem.");
            choose(ui, "Barra de um só sentido", &mut self.one_way_member, &members, "Selecione");
            ui.horizontal(|ui| {
                for (k, label) in ONE_WAY_KINDS.iter().enumerate() { ui.radio_value(&mut self.one_way_kind, k, *label); }
            });
            if self.one_way_kind == 2 {
                text_field(ui, "Protensão do cabo (kN)", &mut self.one_way_pretension_kn);
            }
            text_field(ui, "Justificativa da barra de um só sentido", &mut self.one_way_justification);
            if ui.button("Aplicar barra de um só sentido").clicked() {
                match self.one_way_input() {
                    Ok(member) => {
                        let id = state.one_way_members.iter().find(|m| Some(m.spec.member_id) == self.one_way_member).map_or_else(Uuid::new_v4, |m| m.id);
                        submit(project, MechanicsEdit::PutOneWayMember { id, member }, actions);
                        self.message.clear();
                    }
                    Err(error) => self.message = error,
                }
            }
            ui.separator();
            ui.strong("Vínculo rígido (excentricidade explícita)");
            choose(ui, "Nó mestre", &mut self.link_master, &nodes, "Selecione");
            choose(ui, "Nó dependente", &mut self.link_slave, &nodes, "Selecione");
            text_field(ui, "Justificativa do vínculo", &mut self.link_justification);
            if ui.button("Aplicar vínculo rígido").clicked() {
                match (self.link_master, self.link_slave) {
                    (Some(master), Some(slave)) => submit(project, MechanicsEdit::PutRigidLink { id: Uuid::new_v4(), link: RigidLinkInput { name: "Vínculo rígido".into(), master_node_id: master, slave_node_id: slave, coupled: [true; 6], justification: self.link_justification.clone() } }, actions),
                    _ => self.message = "Selecione os nós mestre e dependente.".into(),
                }
            }
            ui.separator();
            ui.strong("Diafragma do pavimento (plano XY, nós na cota do mestre)");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.diaphragm_kind, DiaphragmKind::Rigid, "Rígido");
                ui.radio_value(&mut self.diaphragm_kind, DiaphragmKind::Flexible, "Flexível");
                ui.radio_value(&mut self.diaphragm_kind, DiaphragmKind::SemiRigid, "Semirrígido (membrana das cascas)");
            });
            text_field(ui, "Nome do diafragma", &mut self.diaphragm_name);
            choose(ui, "Nó mestre do diafragma", &mut self.diaphragm_master, &nodes, "Selecione");
            let materials: Vec<_> = project.model.materials.iter().map(|m| (m.id, m.name.clone())).collect();
            text_field(ui, "Espessura da laje (m, opcional)", &mut self.diaphragm_thickness);
            choose(ui, "Material da laje", &mut self.diaphragm_material, &materials, "Selecione");
            text_field(ui, "Fração de aberturas da laje (0 a 1)", &mut self.diaphragm_openings);
            text_field(ui, "Justificativa do diafragma", &mut self.diaphragm_justification);
            if ui.button("Aplicar diafragma").clicked() {
                match self.diaphragm_input(project) {
                    Ok(diaphragm) => {
                        submit(project, MechanicsEdit::PutDiaphragm { id: Uuid::new_v4(), diaphragm }, actions);
                        self.message.clear();
                    }
                    Err(error) => self.message = error,
                }
            }
            ui.separator();
            ui.strong("Hipóteses registradas");
            for support in &state.supports {
                ui.horizontal(|ui| { ui.label(format!("Apoio {}: {}", support.spec.name, support.spec.justification)); if ui.button(format!("Retirar apoio {}", support.spec.name)).clicked() { submit(project, MechanicsEdit::Remove { id: support.id }, actions); } });
            }
            for release in &state.releases {
                let name = members.iter().find(|(id, _)| *id == release.spec.member_id).map_or("?", |(_, n)| n.as_str());
                ui.horizontal(|ui| { ui.label(format!("Liberação {name} ({:?}): {}", release.spec.end, release.spec.justification)); if ui.button(format!("Retirar liberação {name} {:?}", release.spec.end)).clicked() { submit(project, MechanicsEdit::Remove { id: release.id }, actions); } });
            }
            for item in &state.one_way_members {
                let name = members.iter().find(|(id, _)| *id == item.spec.member_id).map_or("?", |(_, n)| n.as_str());
                let tension = match item.spec.behavior { OneWayBehavior::Cable { pretension_n } => format!(", {} kN", pretension_n / 1.0e3), _ => String::new() };
                ui.horizontal(|ui| { ui.label(format!("{name}: {}{tension}. {}", item.spec.behavior.label(), item.spec.justification)); if ui.button(format!("Retirar um só sentido {name}")).clicked() { submit(project, MechanicsEdit::Remove { id: item.id }, actions); } });
            }
            for link in &state.links {
                ui.horizontal(|ui| { ui.label(format!("{}: {}", link.spec.name, link.spec.justification)); if ui.button(format!("Retirar vínculo {}", link.id)).clicked() { submit(project, MechanicsEdit::Remove { id: link.id }, actions); } });
            }
            for diaphragm in &state.diaphragms {
                let kind = match diaphragm.spec.kind { DiaphragmKind::Rigid => "rígido", DiaphragmKind::Flexible => "flexível", DiaphragmKind::SemiRigid => "semirrígido" };
                ui.horizontal(|ui| { ui.label(format!("Diafragma {} ({kind}, {} nós): {}", diaphragm.spec.name, diaphragm.spec.node_ids.len(), diaphragm.spec.justification)); if ui.button(format!("Retirar diafragma {}", diaphragm.spec.name)).clicked() { submit(project, MechanicsEdit::Remove { id: diaphragm.id }, actions); } });
            }
            for equation in &state.equations {
                ui.horizontal(|ui| { ui.label(format!("Equação de vínculo {} ({} termos): {}", equation.spec.name, equation.spec.terms.len(), equation.spec.justification)); if ui.button(format!("Retirar equação {}", equation.spec.name)).clicked() { submit(project, MechanicsEdit::Remove { id: equation.id }, actions); } });
            }
            if !self.message.is_empty() { ui.colored_label(egui::Color32::from_rgb(255, 145, 145), &self.message); }
        });
    }
}
