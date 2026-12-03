//! PRU-019: modelos de partida para casa, edifício e galpão.
//!
//! Um modelo de partida só organiza a geometria a partir de dimensões que o
//! projetista informa com unidade. Material e seções são escolhas explícitas
//! do projeto, nunca valores do modelo. Tudo o que o modelo não define (ações,
//! fundações, estabilidade, verificação das seções e elementos omitidos) fica
//! registrado como pendência e aparece como impedimento na revisão até que o
//! projetista registre a decisão com justificativa. Registrar a decisão não
//! aprova cálculo e não dispensa as demais conferências da revisão.
use crate::framing::{
    self, FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use crate::layout::{self, AxisInput, LayoutEdit, LayoutPoint, parse_length};
use crate::model::PhysicalRole;
use crate::surfaces::{LocalPoint, SurfaceFrame, SurfaceKind, SurfaceSpec, SurfaceSupport};
use crate::units::{Point3, PointInput};
use crate::{DomainError, LengthUnit, Project, validate_name};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Limite de peças geradas por aplicação, para manter a prévia conferível.
pub const MAX_STARTER_OBJECTS: usize = 600;
const MAX_BAYS: usize = 12;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StarterKind {
    /// Até três pavimentos, pilares, vigas e lajes maciças.
    House,
    /// Dois ou mais pavimentos, pilares contínuos, vigas e lajes maciças.
    Building,
    /// Um pavimento com pórticos de duas águas e vigas de beiral.
    Shed,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterInput {
    pub kind: StarterKind,
    pub name: String,
    pub material_id: Uuid,
    pub column_section_id: Uuid,
    pub beam_section_id: Uuid,
    /// Vãos sucessivos na direção X, cada um com unidade (m, cm ou mm).
    pub bays_x: Vec<String>,
    /// Vãos sucessivos na direção Y. No galpão, distância entre pórticos.
    pub bays_y: Vec<String>,
    /// Altura de cada pavimento, de baixo para cima. No galpão, altura do beiral.
    pub storey_heights: Vec<String>,
    /// Espessura das lajes; obrigatória em casa e edifício, ausente no galpão.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slab_thickness: Option<String>,
    /// Elevação da cumeeira sobre o beiral; obrigatória somente no galpão.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ridge_rise: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterPending {
    pub code: String,
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterDecision {
    pub code: String,
    pub justification: String,
    pub actor: String,
    pub revision: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterRecord {
    pub id: Uuid,
    pub input: StarterInput,
    pub level_ids: Vec<Uuid>,
    pub axis_ids: Vec<Uuid>,
    pub object_ids: Vec<Uuid>,
    /// Hipóteses e dados que o modelo de partida não define.
    pub pending: Vec<StarterPending>,
    pub decisions: Vec<StarterDecision>,
}

impl StarterRecord {
    pub fn open_pending(&self) -> impl Iterator<Item = &StarterPending> {
        self.pending
            .iter()
            .filter(|p| !self.decisions.iter().any(|d| d.code == p.code))
    }
}

fn pending(code: &str, description: &str) -> StarterPending {
    StarterPending {
        code: code.into(),
        description: description.into(),
    }
}

/// Pendências declaradas por tipo. A lista é parte do contrato do modelo de partida.
pub fn pending_items(kind: StarterKind) -> Vec<StarterPending> {
    let mut items = vec![
        pending(
            "acoes",
            "Nenhuma ação permanente, variável ou de vento foi definida pelo modelo de partida.",
        ),
        pending(
            "fundacoes",
            "Os pilares nascem sem apoio declarado. Defina apoios ou fundações com justificativa.",
        ),
        pending(
            "material",
            "O material escolhido precisa ter classe e propriedades confirmadas para este projeto.",
        ),
        pending(
            "secoes",
            "As seções informadas são estimativas de partida e não foram verificadas.",
        ),
    ];
    match kind {
        StarterKind::House | StarterKind::Building => {
            items.push(pending(
                "lajes_bordas",
                "As lajes têm apoios pontuais nos pilares. Condições de borda sobre as vigas não foram declaradas.",
            ));
            items.push(pending(
                "escadas_aberturas",
                "Escadas, aberturas, balanços e cargas de paredes não fazem parte do modelo de partida.",
            ));
        }
        StarterKind::Shed => {
            items.push(pending(
                "tercas_contraventamento",
                "Terças, telhas, contraventamentos e travamentos laterais não fazem parte do modelo de partida.",
            ));
            items.push(pending(
                "ligacoes_portico",
                "As ligações dos pórticos são contínuas por omissão. Confirme rótulas ou engastes nas bases e na cumeeira.",
            ));
        }
    }
    if kind == StarterKind::Building {
        items.push(pending(
            "estabilidade_global",
            "Núcleos rígidos, contraventamento e estabilidade global não foram definidos.",
        ));
    }
    items
}

fn lengths(values: &[String], what: &str) -> Result<Vec<f64>, DomainError> {
    values
        .iter()
        .map(|value| {
            let length = parse_length(value)?;
            if length <= 0.1 || length > 100.0 {
                return Err(invalid(format!(
                    "{what} \"{value}\" deve estar entre 0,1 m e 100 m."
                )));
            }
            Ok(length)
        })
        .collect()
}

fn cumulative(spans: &[f64]) -> Vec<f64> {
    let mut positions = vec![0.0];
    for span in spans {
        positions.push(positions.last().copied().unwrap_or(0.0) + span);
    }
    positions
}

fn at(values: [f64; 3]) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    }
}

struct Builder<'a> {
    project: &'a mut Project,
    actor: &'a str,
    revision: u64,
    input: &'a StarterInput,
    objects: Vec<Uuid>,
}

impl Builder<'_> {
    fn member(
        &mut self,
        name: String,
        kind: MemberKind,
        start: LayoutPoint,
        end: LayoutPoint,
        section_id: Uuid,
        connections: [Option<Uuid>; 2],
    ) -> Result<framing::FramingRecord, DomainError> {
        let id = Uuid::new_v4();
        framing::apply(
            self.project,
            FramingEdit::PutMember {
                id,
                input: Box::new(FramingInput {
                    name,
                    kind,
                    path: MemberPath::Straight { start, end },
                    material_id: self.input.material_id,
                    sections: vec![SectionStation {
                        fraction: 0.0,
                        section_id,
                    }],
                    variation: SectionVariation::Constant,
                    alignment: SectionAlignment::Centroid,
                    eccentricity: PointInput {
                        values: [0.0; 3],
                        unit: LengthUnit::Metre,
                    },
                    roll_degrees: 0.0,
                    connections,
                }),
            },
            self.actor,
            self.revision,
        )?;
        self.objects.push(id);
        let object = self
            .project
            .objects
            .iter()
            .find(|o| o.id == id)
            .ok_or(DomainError::UnknownReference(id))?;
        framing::metadata(object)?.ok_or_else(|| invalid("Peça de partida sem registro."))
    }

    fn layout(&mut self, command: LayoutEdit) -> Result<(), DomainError> {
        layout::apply(self.project, command, self.actor, self.revision)
    }
}

fn grid(axis_x: Uuid, axis_y: Uuid, level_id: Uuid) -> LayoutPoint {
    LayoutPoint::GridIntersection {
        first_axis_id: axis_x,
        second_axis_id: axis_y,
        level_id,
        offset: "0 m".into(),
    }
}

fn axis_name(index: usize) -> String {
    let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    (letters[index % 26] as char).to_string()
}

fn top(record: &framing::FramingRecord) -> Uuid {
    *record.node_ids.last().expect("peça com nós")
}

/// Aplica o modelo de partida e devolve o registro com as pendências declaradas.
pub(crate) fn apply_starter(
    project: &mut Project,
    id: Uuid,
    input: StarterInput,
    actor: &str,
    revision: u64,
) -> Result<StarterRecord, DomainError> {
    validate_name(&input.name)?;
    if id.is_nil() {
        return Err(invalid("O modelo de partida exige identidade própria."));
    }
    if !project
        .model
        .materials
        .iter()
        .any(|m| m.id == input.material_id)
    {
        return Err(DomainError::UnknownReference(input.material_id));
    }
    let bays_x = lengths(&input.bays_x, "Vão em X")?;
    let bays_y = lengths(&input.bays_y, "Vão em Y")?;
    let heights = lengths(&input.storey_heights, "Altura de pavimento")?;
    if bays_x.is_empty() || bays_y.is_empty() || bays_x.len() > MAX_BAYS || bays_y.len() > MAX_BAYS
    {
        return Err(invalid(format!(
            "Informe de 1 a {MAX_BAYS} vãos em cada direção."
        )));
    }
    let storeys = heights.len();
    match input.kind {
        StarterKind::House if !(1..=3).contains(&storeys) => {
            return Err(invalid("A casa de partida tem de 1 a 3 pavimentos."));
        }
        StarterKind::Building if !(2..=30).contains(&storeys) => {
            return Err(invalid("O edifício de partida tem de 2 a 30 pavimentos."));
        }
        StarterKind::Shed if storeys != 1 || bays_x.len() != 1 => {
            return Err(invalid(
                "O galpão de partida tem um pavimento e um único vão transversal em X.",
            ));
        }
        _ => {}
    }
    let (nx, ny) = (bays_x.len() + 1, bays_y.len() + 1);
    let estimated = match input.kind {
        StarterKind::Shed => ny * 4 + 2 * bays_y.len(),
        _ => storeys * (nx * ny + bays_x.len() * ny + bays_y.len() * nx + 1),
    };
    if estimated > MAX_STARTER_OBJECTS {
        return Err(invalid(format!(
            "O modelo geraria {estimated} peças; o limite por aplicação é {MAX_STARTER_OBJECTS}. Divida em etapas."
        )));
    }
    let slab_thickness = match (input.kind, &input.slab_thickness) {
        (StarterKind::Shed, None) => None,
        (StarterKind::Shed, Some(_)) => {
            return Err(invalid("O galpão de partida não gera lajes."));
        }
        (_, Some(value)) => {
            let t = parse_length(value)?;
            if !(0.05..=1.0).contains(&t) {
                return Err(invalid("A espessura da laje deve estar entre 5 cm e 1 m."));
            }
            Some(t)
        }
        (_, None) => {
            return Err(invalid(
                "Informe a espessura das lajes; o modelo de partida não presume esse valor.",
            ));
        }
    };
    let ridge = match (input.kind, &input.ridge_rise) {
        (StarterKind::Shed, Some(value)) => {
            let rise = parse_length(value)?;
            if !(0.0..=50.0).contains(&rise) || rise <= 0.0 {
                return Err(invalid(
                    "A elevação da cumeeira deve ser positiva e até 50 m.",
                ));
            }
            Some(rise)
        }
        (StarterKind::Shed, None) => {
            return Err(invalid(
                "Informe a elevação da cumeeira; o modelo de partida não presume inclinação.",
            ));
        }
        (_, Some(_)) => return Err(invalid("Somente o galpão usa cumeeira.")),
        (_, None) => None,
    };

    let xs = cumulative(&bays_x);
    let ys = cumulative(&bays_y);
    let elevations = cumulative(&heights);
    let mut builder = Builder {
        project,
        actor,
        revision,
        input: &input,
        objects: Vec::new(),
    };
    let level_ids: Vec<Uuid> = (0..elevations.len()).map(|_| Uuid::new_v4()).collect();
    for (index, (level_id, z)) in level_ids.iter().zip(&elevations).enumerate() {
        let name = if index == 0 {
            format!("{} - base", input.name)
        } else {
            format!("{} - nível {index}", input.name)
        };
        builder.layout(LayoutEdit::PutLevel {
            id: *level_id,
            name,
            elevation: format!("{z} m"),
        })?;
    }
    let (lx, ly) = (xs[nx - 1], ys[ny - 1]);
    let mut axis_ids = Vec::new();
    let mut axes_x = Vec::new();
    for (i, x) in xs.iter().enumerate() {
        let id = Uuid::new_v4();
        builder.layout(LayoutEdit::PutAxis {
            id,
            input: AxisInput {
                name: format!("{} {}", input.name, axis_name(i)),
                origin: PointInput {
                    values: [*x, 0.0, 0.0],
                    unit: LengthUnit::Metre,
                },
                angle_degrees: 90.0,
                offset: "0 m".into(),
                extent: format!("{ly} m"),
                frame_id: None,
            },
        })?;
        axes_x.push(id);
    }
    let mut axes_y = Vec::new();
    for (j, y) in ys.iter().enumerate() {
        let id = Uuid::new_v4();
        builder.layout(LayoutEdit::PutAxis {
            id,
            input: AxisInput {
                name: format!("{} {}", input.name, j + 1),
                origin: PointInput {
                    values: [0.0, *y, 0.0],
                    unit: LengthUnit::Metre,
                },
                angle_degrees: 0.0,
                offset: "0 m".into(),
                extent: format!("{lx} m"),
                frame_id: None,
            },
        })?;
        axes_y.push(id);
    }
    axis_ids.extend(&axes_x);
    axis_ids.extend(&axes_y);

    if let Some(rise) = ridge {
        // Galpão: um pórtico por eixo Y e vigas de beiral entre pórticos.
        let eave = level_ids[1];
        let mut eave_nodes = Vec::new();
        for (j, axis_y) in axes_y.iter().enumerate() {
            let left = builder.member(
                format!("{} - pilar {}{}", input.name, axis_name(0), j + 1),
                MemberKind::Column,
                grid(axes_x[0], *axis_y, level_ids[0]),
                grid(axes_x[0], *axis_y, eave),
                input.column_section_id,
                [None, None],
            )?;
            let right = builder.member(
                format!("{} - pilar {}{}", input.name, axis_name(1), j + 1),
                MemberKind::Column,
                grid(axes_x[1], *axis_y, level_ids[0]),
                grid(axes_x[1], *axis_y, eave),
                input.column_section_id,
                [None, None],
            )?;
            let ridge_point = at([lx / 2.0, ys[j], elevations[1] + rise]);
            let first = builder.member(
                format!("{} - tesoura {} esquerda", input.name, j + 1),
                MemberKind::Beam,
                grid(axes_x[0], *axis_y, eave),
                ridge_point.clone(),
                input.beam_section_id,
                [Some(top(&left)), None],
            )?;
            builder.member(
                format!("{} - tesoura {} direita", input.name, j + 1),
                MemberKind::Beam,
                ridge_point,
                grid(axes_x[1], *axis_y, eave),
                input.beam_section_id,
                [Some(top(&first)), Some(top(&right))],
            )?;
            eave_nodes.push([top(&left), top(&right)]);
        }
        for j in 0..bays_y.len() {
            for (side, axis_x) in axes_x.iter().enumerate() {
                builder.member(
                    format!(
                        "{} - viga de beiral {}{}",
                        input.name,
                        axis_name(side),
                        j + 1
                    ),
                    MemberKind::Beam,
                    grid(*axis_x, axes_y[j], eave),
                    grid(*axis_x, axes_y[j + 1], eave),
                    input.beam_section_id,
                    [Some(eave_nodes[j][side]), Some(eave_nodes[j + 1][side])],
                )?;
            }
        }
    } else {
        let thickness = slab_thickness.expect("validada acima");
        let mut below: Vec<Vec<Option<Uuid>>> = vec![vec![None; ny]; nx];
        for storey in 1..=storeys {
            let level = level_ids[storey];
            let mut columns = vec![vec![Uuid::nil(); ny]; nx];
            let mut tops = vec![vec![Uuid::nil(); ny]; nx];
            for i in 0..nx {
                for j in 0..ny {
                    let record = builder.member(
                        format!("{} - P{}{} N{storey}", input.name, axis_name(i), j + 1),
                        MemberKind::Column,
                        grid(axes_x[i], axes_y[j], level_ids[storey - 1]),
                        grid(axes_x[i], axes_y[j], level),
                        input.column_section_id,
                        [below[i][j], None],
                    )?;
                    columns[i][j] = *builder.objects.last().expect("pilar criado");
                    tops[i][j] = top(&record);
                }
            }
            for j in 0..ny {
                for i in 0..bays_x.len() {
                    builder.member(
                        format!(
                            "{} - V{}{}-{} N{storey}",
                            input.name,
                            j + 1,
                            axis_name(i),
                            axis_name(i + 1)
                        ),
                        MemberKind::Beam,
                        grid(axes_x[i], axes_y[j], level),
                        grid(axes_x[i + 1], axes_y[j], level),
                        input.beam_section_id,
                        [Some(tops[i][j]), Some(tops[i + 1][j])],
                    )?;
                }
            }
            for i in 0..nx {
                for j in 0..bays_y.len() {
                    builder.member(
                        format!(
                            "{} - V{}{}-{} N{storey}",
                            input.name,
                            axis_name(i),
                            j + 1,
                            j + 2
                        ),
                        MemberKind::Beam,
                        grid(axes_x[i], axes_y[j], level),
                        grid(axes_x[i], axes_y[j + 1], level),
                        input.beam_section_id,
                        [Some(tops[i][j]), Some(tops[i][j + 1])],
                    )?;
                }
            }
            let mut supports = Vec::new();
            for (i, x) in xs.iter().enumerate() {
                for (j, y) in ys.iter().enumerate() {
                    supports.push(SurfaceSupport {
                        object_id: columns[i][j],
                        point: LocalPoint::new(*x, *y),
                    });
                }
            }
            let slab = crate::surfaces::put_surface(
                builder.project,
                None,
                SurfaceSpec {
                    name: format!("{} - laje N{storey}", input.name),
                    role: PhysicalRole::AnalyticalSource,
                    material_id: Some(input.material_id),
                    environment_id: None,
                    frame: SurfaceFrame {
                        origin_m: Point3::try_from([0.0, 0.0, elevations[storey]])?,
                        ..SurfaceFrame::default()
                    },
                    kind: SurfaceKind::SolidSlab {},
                    outline: vec![
                        LocalPoint::new(0.0, 0.0),
                        LocalPoint::new(lx, 0.0),
                        LocalPoint::new(lx, ly),
                        LocalPoint::new(0.0, ly),
                    ],
                    openings: vec![],
                    thickness_m: thickness,
                    regions: vec![],
                    supports,
                    edge_conditions: vec![],
                },
                actor,
                revision,
            )?;
            builder.objects.push(slab);
            let mut layout_state = layout::state(builder.project)?;
            layout_state.bindings.push(layout::LevelBinding {
                object_id: slab,
                level_id: level,
                offset_m: 0.0,
            });
            layout::save(builder.project, &layout_state)?;
            below = tops
                .into_iter()
                .map(|c| c.into_iter().map(Some).collect())
                .collect();
        }
    }
    let objects = builder.objects;
    Ok(StarterRecord {
        id,
        input: input.clone(),
        level_ids,
        axis_ids,
        object_ids: objects,
        pending: pending_items(input.kind),
        decisions: Vec::new(),
    })
}
