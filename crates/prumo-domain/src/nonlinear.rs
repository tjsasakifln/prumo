//! PRU-027: hipóteses de não linearidade física do modelo analítico.
//!
//! Leis constitutivas uniaxiais, seções de fibras, barras com integração por
//! fibras e molas não lineares são dados do projeto, com origem declarada dos
//! parâmetros. Ficam no mesmo registro das hipóteses mecânicas (PRU-016), de
//! modo que qualquer mudança torna obsoletos os resultados que as usaram.
//!
//! As leis e as seções usam os tipos do motor (`prumo-solver`) para que a
//! validação do projeto seja a mesma aplicada pelo motor: o domínio não
//! mantém uma cópia divergente das regras. Nenhum valor normativo é sugerido:
//! todos os parâmetros vêm do usuário, com a fonte informada.
use crate::mechanics::{Dof, MechanicsState, RestraintFrame, SupportCondition};
use crate::{DomainError, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub use prumo_mechanics::constitutive::{
    HardeningRule, LawModel, LawQuantity, ResistedSense, TensionSoftening,
};
pub use prumo_mechanics::fiber::{FiberPatch, FiberPoint};

/// Limites do motor repetidos aqui para recusar antes de gravar.
pub const MAX_ELEMENTS_PER_MEMBER: u32 = prumo_mechanics::limits::MAX_ELEMENTS_PER_MEMBER;
pub const MAX_INTEGRATION_POINTS: u32 = prumo_mechanics::limits::MAX_INTEGRATION_POINTS;
pub const MAX_SOURCE_CHARACTERS: usize = prumo_mechanics::limits::MAX_SOURCE_CHARACTERS;
pub const MAX_LAWS: usize = prumo_mechanics::limits::MAX_LAWS;
pub const MAX_SECTIONS: usize = prumo_mechanics::limits::MAX_SECTIONS;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

/// Lei constitutiva uniaxial com a origem dos parâmetros.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstitutiveLawInput {
    pub name: String,
    pub quantity: LawQuantity,
    /// Parâmetros em SI (Pa, N/m, N·m/rad; deformação adimensional).
    pub model: LawModel,
    /// Origem dos parâmetros (ensaio, norma e item, catálogo). Obrigatória.
    pub source: String,
}

/// Seção de fibras. O campo `law` de cada retângulo ou fibra pontual é o
/// identificador (UUID) de uma lei tensão-deformação do projeto. Coordenadas
/// y, z nos eixos locais da barra, em metros, a partir do eixo analítico.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiberSectionInput {
    pub name: String,
    #[serde(default)]
    pub patches: Vec<FiberPatch>,
    #[serde(default)]
    pub points: Vec<FiberPoint>,
}

/// Barra analítica calculada por fibras na análise não linear.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearMemberInput {
    pub member_id: Uuid,
    pub section_id: Uuid,
    /// Subelementos ao longo da barra (estudo de malha pelo usuário).
    pub elements: u32,
    /// Pontos de Gauss-Legendre por subelemento (1 a 5).
    pub integration_points: u32,
    pub justification: String,
}

/// Mola não linear num grau livre de um nó (eixos de engenharia).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearSpringInput {
    pub name: String,
    pub node_id: Uuid,
    pub dof: Dof,
    pub law_id: Uuid,
    pub justification: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstitutiveLaw {
    pub id: Uuid,
    pub spec: ConstitutiveLawInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiberSectionDefinition {
    pub id: Uuid,
    pub spec: FiberSectionInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearMember {
    pub id: Uuid,
    pub spec: NonlinearMemberInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearSpring {
    pub id: Uuid,
    pub spec: NonlinearSpringInput,
}

impl ConstitutiveLaw {
    /// Lei no contrato do motor, identificada pelo UUID do projeto.
    pub fn to_solver(&self) -> prumo_mechanics::constitutive::UniaxialLaw {
        prumo_mechanics::constitutive::UniaxialLaw {
            id: self.id.to_string(),
            quantity: self.spec.quantity,
            model: self.spec.model.clone(),
            source: self.spec.source.clone(),
        }
    }
}

impl FiberSectionDefinition {
    pub fn to_solver(&self) -> prumo_mechanics::fiber::FiberSection {
        prumo_mechanics::fiber::FiberSection {
            id: self.id.to_string(),
            patches: self.spec.patches.clone(),
            points: self.spec.points.clone(),
        }
    }
}

fn justification(text: &str, context: &str) -> Result<(), DomainError> {
    if text.trim().is_empty()
        || text.chars().count() > crate::mechanics::MAX_JUSTIFICATION_CHARACTERS
        || text.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(invalid(format!(
            "{context}: justificativa obrigatória, com até {} caracteres.",
            crate::mechanics::MAX_JUSTIFICATION_CHARACTERS
        )));
    }
    Ok(())
}

/// Identificadores das hipóteses não lineares (usados para separar as fontes
/// da análise linear, que não as consome).
pub fn ids(state: &MechanicsState) -> BTreeSet<Uuid> {
    state
        .laws
        .iter()
        .map(|x| x.id)
        .chain(state.fiber_sections.iter().map(|x| x.id))
        .chain(state.nonlinear_members.iter().map(|x| x.id))
        .chain(state.nonlinear_springs.iter().map(|x| x.id))
        .collect()
}

/// Hipóteses que uma análise não linear física consome: todas as barras por
/// fibras e molas, as seções dessas barras e dos estudos pedidos, e as leis
/// citadas por essas seções e molas. Leis e seções declaradas e não usadas
/// ficam fora do pedido e das fontes, e mudá-las não torna o resultado
/// obsoleto.
pub fn used_ids(state: &MechanicsState, studied_sections: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    let mut used: BTreeSet<Uuid> = state
        .nonlinear_members
        .iter()
        .map(|x| x.id)
        .chain(state.nonlinear_springs.iter().map(|x| x.id))
        .collect();
    let sections: BTreeSet<Uuid> = state
        .nonlinear_members
        .iter()
        .map(|x| x.spec.section_id)
        .chain(studied_sections.iter().copied())
        .collect();
    let mut laws: BTreeSet<String> = state
        .nonlinear_springs
        .iter()
        .map(|x| x.spec.law_id.to_string())
        .collect();
    for section in state
        .fiber_sections
        .iter()
        .filter(|x| sections.contains(&x.id))
    {
        used.insert(section.id);
        laws.extend(section.spec.patches.iter().map(|p| p.law.clone()));
        laws.extend(section.spec.points.iter().map(|p| p.law.clone()));
    }
    used.extend(
        state
            .laws
            .iter()
            .filter(|x| laws.contains(&x.id.to_string()))
            .map(|x| x.id),
    );
    used
}

pub(crate) fn validate(project: &Project, state: &MechanicsState) -> Result<(), DomainError> {
    if state.laws.len() > MAX_LAWS || state.fiber_sections.len() > MAX_SECTIONS {
        return Err(DomainError::ModelLimit);
    }
    let mut laws: BTreeMap<String, LawQuantity> = BTreeMap::new();
    for law in &state.laws {
        let l = &law.spec;
        let context = format!("Lei constitutiva '{}' ({})", l.name, law.id);
        validate_name(&l.name)?;
        if l.source.trim().is_empty()
            || l.source.chars().count() > MAX_SOURCE_CHARACTERS
            || l.source.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "{context}: informe a origem dos parâmetros (ensaio, norma e item, catálogo), com até {MAX_SOURCE_CHARACTERS} caracteres. O Prumo não sugere valores."
            )));
        }
        l.model
            .validate(l.quantity)
            .map_err(|e| invalid(format!("{context}: {e}.")))?;
        laws.insert(law.id.to_string(), l.quantity);
    }
    let mut sections = BTreeSet::new();
    for section in &state.fiber_sections {
        let s = &section.spec;
        let context = format!("Seção de fibras '{}' ({})", s.name, section.id);
        validate_name(&s.name)?;
        let references = s
            .patches
            .iter()
            .map(|p| p.law.as_str())
            .chain(s.points.iter().map(|p| p.law.as_str()));
        for law in references {
            match laws.get(law) {
                Some(LawQuantity::StressStrain) => {}
                Some(_) => {
                    return Err(invalid(format!(
                        "{context}: a lei {law} não é tensão-deformação."
                    )));
                }
                None => {
                    return Err(invalid(format!(
                        "{context}: a lei {law} não existe no projeto."
                    )));
                }
            }
        }
        let index: BTreeMap<&str, usize> = laws
            .keys()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect();
        section
            .to_solver()
            .validate(&index)
            .map_err(|e| invalid(format!("{context}: {e}.")))?;
        sections.insert(section.id);
    }
    let mut members = BTreeSet::new();
    for member in &state.nonlinear_members {
        let m = &member.spec;
        let context = format!("Barra não linear ({})", member.id);
        justification(&m.justification, &context)?;
        if !project
            .model
            .analytical_members
            .iter()
            .any(|x| x.id == m.member_id)
        {
            return Err(invalid(format!("{context}: barra analítica inexistente.")));
        }
        if !sections.contains(&m.section_id) {
            return Err(invalid(format!("{context}: seção de fibras inexistente.")));
        }
        // The same checks and codes as the engine (prumo-mechanics).
        let truss = crate::framing::analytical_behavior(project, m.member_id)?
            == crate::framing::MemberBehavior::AxialOnly;
        let released = state
            .releases
            .iter()
            .any(|r| r.spec.member_id == m.member_id);
        if let Some((code, message)) = prumo_mechanics::limits::fiber_member_errors(
            truss,
            m.elements,
            m.integration_points,
            released,
        )
        .into_iter()
        .next()
        {
            return Err(invalid(format!("{context} [{code}]: {message}")));
        }
        if !members.insert(m.member_id) {
            return Err(invalid(format!(
                "{context}: a barra já possui atribuição não linear; edite a existente."
            )));
        }
    }
    let mut springs = BTreeSet::new();
    for spring in &state.nonlinear_springs {
        let s = &spring.spec;
        let context = format!("Mola não linear '{}' ({})", s.name, spring.id);
        validate_name(&s.name)?;
        justification(&s.justification, &context)?;
        if !project
            .model
            .analytical_nodes
            .iter()
            .any(|x| x.id == s.node_id)
        {
            return Err(invalid(format!("{context}: nó inexistente.")));
        }
        let expected = if s.dof.is_rotation() {
            LawQuantity::MomentRotation
        } else {
            LawQuantity::ForceDisplacement
        };
        match laws.get(&s.law_id.to_string()) {
            Some(q) if *q == expected => {}
            Some(_) => {
                return Err(invalid(format!(
                    "{context}: o grau {} exige lei {}.",
                    s.dof.label(),
                    if s.dof.is_rotation() {
                        "momento-rotação"
                    } else {
                        "força-deslocamento"
                    }
                )));
            }
            None => return Err(invalid(format!("{context}: lei inexistente."))),
        }
        if !springs.insert((s.node_id, s.dof)) {
            return Err(invalid(format!(
                "{context}: o grau {} do nó já possui mola não linear.",
                s.dof.label()
            )));
        }
        if let Some(support) = state.supports.iter().find(|x| x.spec.node_id == s.node_id) {
            if !matches!(support.spec.frame, RestraintFrame::Engineering {}) {
                return Err(invalid(format!(
                    "{context}: o apoio do nó tem referencial girado; a mola não linear usa os eixos de engenharia."
                )));
            }
            if support.spec.conditions[s.dof.index()] != (SupportCondition::Free {}) {
                return Err(invalid(format!(
                    "{context}: o grau {} já está restringido pelo apoio '{}'. Deixe-o livre no apoio; a mola não linear é o vínculo desse grau.",
                    s.dof.label(),
                    support.spec.name
                )));
            }
        }
    }
    Ok(())
}
