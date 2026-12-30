//! Actions and their combinations (PRU-031 and PRU-032).
//!
//! A rule is a set of declared coefficients. The generator only enumerates:
//! which variable action leads, which others accompany it, which permanent
//! ones are unfavourable or favourable, within the simultaneity groups. Every
//! factor of a combination is the product of coefficients of the rule, each
//! one with standard, edition, item and condition.
use crate::declared::{Coefficient, Refusal, refusal, text};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_COMBINATIONS: usize = 20_000;
pub const MAX_COMBINED_ACTIONS: usize = 200;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionCategory {
    SelfWeight,
    /// Finishes, waterproofing, ceilings.
    PermanentFinish,
    Partition,
    PermanentEquipment,
    Occupancy,
    Storage,
    VariableEquipment,
    Temperature,
    Shrinkage,
    Settlement,
    Liquid,
    Soil,
    Erection,
    Wind,
    Seismic,
    Exceptional,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Variability {
    Permanent,
    Variable,
    Exceptional,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadDuration {
    Permanent,
    Long,
    Medium,
    Short,
    Instantaneous,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CombinedAction {
    pub id: String,
    pub name: String,
    pub category: ActionCategory,
    pub variability: Variability,
    pub duration: LoadDuration,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Simultaneity {
    /// At most one of the actions acts at a time.
    Exclusive,
    /// Either all act or none does.
    Together,
}

/// Variable actions that are not independent. An action belongs to at most one
/// group; without a group it may or may not act (alternate loading).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SimultaneityGroup {
    pub id: String,
    pub kind: Simultaneity,
    pub actions: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CombinationKind {
    /// Ultimate, persistent situation.
    UltimateNormal,
    /// Ultimate, transient situation (special or during construction).
    UltimateTransient,
    /// Ultimate with one exceptional action.
    UltimateExceptional,
    ServiceQuasiPermanent,
    ServiceFrequent,
    ServiceRare,
}

/// How the permanent actions take the unfavourable or favourable coefficient.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermanentGrouping {
    /// All unfavourable or all favourable.
    Together,
    /// Each action on its own.
    Independent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermanentFactors {
    pub category: ActionCategory,
    pub unfavourable: Coefficient,
    pub favourable: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VariableFactors {
    pub category: ActionCategory,
    /// Durations covered; empty covers all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub durations: Vec<LoadDuration>,
    /// Coefficients multiplied when the action leads.
    pub leading: Vec<Coefficient>,
    /// Coefficients multiplied when it accompanies another one.
    pub companion: Vec<Coefficient>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExceptionalFactors {
    pub category: ActionCategory,
    pub factor: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CombinationRule {
    pub name: String,
    pub kind: CombinationKind,
    pub permanent_grouping: PermanentGrouping,
    pub permanent: Vec<PermanentFactors>,
    pub variable: Vec<VariableFactors>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptional: Vec<ExceptionalFactors>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Unfavourable,
    Favourable,
    Leading,
    Companion,
    Exceptional,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Term {
    pub action: String,
    pub role: Role,
    pub factor: f64,
}

/// Actions that are absent from `terms` do not act.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Combination {
    pub id: String,
    /// Name of the rule that holds the coefficients.
    pub rule: String,
    pub kind: CombinationKind,
    pub terms: Vec<Term>,
}

impl Combination {
    /// Combined value of a linear response, one value per action.
    pub fn value(&self, response: &BTreeMap<String, f64>) -> f64 {
        self.terms
            .iter()
            .map(|t| t.factor * response.get(&t.action).copied().unwrap_or(0.0))
            .sum()
    }
    /// Expression that a person can read and repeat.
    pub fn expression(&self, names: &BTreeMap<String, String>) -> String {
        self.terms
            .iter()
            .map(|t| {
                let name = names.get(&t.action).unwrap_or(&t.action);
                format!("{}·{name}", (t.factor * 1e6).round() / 1e6)
            })
            .collect::<Vec<_>>()
            .join(" + ")
    }
}

fn product(coefficients: &[Coefficient]) -> f64 {
    coefficients.iter().map(|c| c.value).product()
}

impl CombinationRule {
    pub fn error(&self) -> Option<String> {
        if !text(&self.name, 200) {
            return Some("regra sem nome".into());
        }
        let mut seen = BTreeSet::new();
        for p in &self.permanent {
            if !seen.insert(p.category) {
                return Some(format!("categoria permanente {:?} repetida", p.category));
            }
            for (c, what) in [
                (&p.unfavourable, "desfavorável"),
                (&p.favourable, "favorável"),
            ] {
                if let Some(e) =
                    c.error(&format!("{:?}, coeficiente {what}", p.category), 0.0, 10.0)
                {
                    return Some(e);
                }
            }
        }
        let mut seen = BTreeSet::new();
        for v in &self.variable {
            let durations = if v.durations.is_empty() {
                vec![None]
            } else {
                v.durations.iter().copied().map(Some).collect()
            };
            for d in durations {
                if seen.contains(&(v.category, None))
                    || !seen.insert((v.category, d))
                    || (d.is_none() && seen.iter().filter(|x| x.0 == v.category).count() > 1)
                {
                    return Some(format!(
                        "categoria variável {:?} repetida para a mesma duração",
                        v.category
                    ));
                }
            }
            if v.leading.is_empty() || v.companion.is_empty() {
                return Some(format!(
                    "{:?}: informe os coeficientes de principal e de acompanhante",
                    v.category
                ));
            }
            for c in v.leading.iter().chain(&v.companion) {
                if let Some(e) = c.error(&format!("{:?}", v.category), 0.0, 10.0) {
                    return Some(e);
                }
            }
        }
        let mut seen = BTreeSet::new();
        for x in &self.exceptional {
            if !seen.insert(x.category) {
                return Some(format!("categoria excepcional {:?} repetida", x.category));
            }
            if let Some(e) = x.factor.error(&format!("{:?}", x.category), 0.0, 10.0) {
                return Some(e);
            }
        }
        if (self.kind == CombinationKind::UltimateExceptional) == self.exceptional.is_empty() {
            return Some("coeficientes de ação excepcional existem só, e sempre, na combinação última excepcional".into());
        }
        None
    }
}

pub fn group_errors(actions: &[CombinedAction], groups: &[SimultaneityGroup]) -> Option<Refusal> {
    let known: BTreeMap<&str, Variability> = actions
        .iter()
        .map(|a| (a.id.as_str(), a.variability))
        .collect();
    let mut used = BTreeSet::new();
    for g in groups {
        if g.actions.len() < 2 {
            return Some(refusal(
                "simultaneity_group_size",
                format!("Grupo '{}': reúna ao menos duas ações.", g.id),
            ));
        }
        for a in &g.actions {
            match known.get(a.as_str()) {
                None => {
                    return Some(refusal(
                        "simultaneity_unknown_action",
                        format!("Grupo '{}': ação '{a}' inexistente.", g.id),
                    ));
                }
                Some(Variability::Variable) => {}
                Some(_) => {
                    return Some(refusal(
                        "simultaneity_not_variable",
                        format!(
                            "Grupo '{}': só ações variáveis podem ser agrupadas; '{a}' não é variável.",
                            g.id
                        ),
                    ));
                }
            }
            if !used.insert(a.as_str()) {
                return Some(refusal(
                    "simultaneity_overlap",
                    format!("A ação '{a}' está em mais de um grupo ou repetida."),
                ));
            }
        }
    }
    None
}

/// Actions of one rule with their factors and the independent choices.
pub struct Plan<'a> {
    rule: &'a CombinationRule,
    /// (action, unfavourable, favourable), in blocks that switch together.
    permanent: Vec<Vec<(&'a str, f64, f64)>>,
    /// (action, leading, companion).
    variable: BTreeMap<&'a str, (f64, f64)>,
    exceptional: Vec<(&'a str, f64)>,
    units: Vec<(Option<Simultaneity>, Vec<&'a str>)>,
}

impl<'a> Plan<'a> {
    pub fn new(
        rule: &'a CombinationRule,
        actions: &'a [CombinedAction],
        groups: &'a [SimultaneityGroup],
    ) -> Result<Self, Refusal> {
        if let Some(e) = rule.error() {
            return Err(refusal(
                "combination_rule_invalid",
                format!("Regra '{}': {e}.", rule.name),
            ));
        }
        if actions.is_empty() || actions.len() > MAX_COMBINED_ACTIONS {
            return Err(refusal(
                "combination_actions",
                format!("Informe de 1 a {MAX_COMBINED_ACTIONS} ações."),
            ));
        }
        if let Some(e) = group_errors(actions, groups) {
            return Err(e);
        }
        let missing = |a: &CombinedAction| {
            refusal(
                "combination_factor_missing",
                format!(
                    "Regra '{}': não há coeficiente para a ação '{}' (categoria {:?}, duração {:?}).",
                    rule.name, a.name, a.category, a.duration
                ),
            )
        };
        let mut permanent = Vec::new();
        let mut variable = BTreeMap::new();
        let mut exceptional = Vec::new();
        for a in actions {
            match a.variability {
                Variability::Permanent => {
                    let f = rule
                        .permanent
                        .iter()
                        .find(|p| p.category == a.category)
                        .ok_or_else(|| missing(a))?;
                    permanent.push((a.id.as_str(), f.unfavourable.value, f.favourable.value));
                }
                Variability::Variable => {
                    let f = rule
                        .variable
                        .iter()
                        .find(|v| {
                            v.category == a.category
                                && (v.durations.is_empty() || v.durations.contains(&a.duration))
                        })
                        .ok_or_else(|| missing(a))?;
                    variable.insert(a.id.as_str(), (product(&f.leading), product(&f.companion)));
                }
                Variability::Exceptional if rule.kind == CombinationKind::UltimateExceptional => {
                    let f = rule
                        .exceptional
                        .iter()
                        .find(|x| x.category == a.category)
                        .ok_or_else(|| missing(a))?;
                    exceptional.push((a.id.as_str(), f.factor.value));
                }
                // An exceptional action has no place in the other kinds.
                Variability::Exceptional => {}
            }
        }
        if rule.kind == CombinationKind::UltimateExceptional && exceptional.is_empty() {
            return Err(refusal(
                "combination_exceptional_action_missing",
                format!(
                    "Regra '{}': combinação excepcional sem nenhuma ação excepcional cadastrada.",
                    rule.name
                ),
            ));
        }
        let grouped: BTreeSet<&str> = groups
            .iter()
            .flat_map(|g| g.actions.iter().map(String::as_str))
            .collect();
        let units = groups
            .iter()
            .map(|g| (Some(g.kind), g.actions.iter().map(String::as_str).collect()))
            .chain(
                variable
                    .keys()
                    .filter(|a| !grouped.contains(*a))
                    .map(|a| (None, vec![*a])),
            )
            .collect();
        Ok(Self {
            rule,
            permanent: match rule.permanent_grouping {
                PermanentGrouping::Together if permanent.is_empty() => vec![],
                PermanentGrouping::Together => vec![permanent],
                PermanentGrouping::Independent => permanent.into_iter().map(|p| vec![p]).collect(),
            },
            variable,
            exceptional,
            units,
        })
    }

    fn leaders(&self) -> Vec<Option<&'a str>> {
        // The exceptional combination has no leading variable action.
        if self.rule.kind == CombinationKind::UltimateExceptional || self.variable.is_empty() {
            return vec![None];
        }
        self.variable.keys().map(|a| Some(*a)).collect()
    }

    fn exceptional_choices(&self) -> Vec<Option<(&'a str, f64)>> {
        if self.exceptional.is_empty() {
            vec![None]
        } else {
            self.exceptional.iter().copied().map(Some).collect()
        }
    }

    /// Sets of variable terms possible in each unit when `leader` leads.
    fn options(
        &self,
        unit: &(Option<Simultaneity>, Vec<&'a str>),
        leader: Option<&str>,
    ) -> Vec<Vec<Term>> {
        let term = |a: &str| {
            let (lead, companion) = self.variable[a];
            let leads = Some(a) == leader;
            Term {
                action: a.to_owned(),
                role: if leads {
                    Role::Leading
                } else {
                    Role::Companion
                },
                factor: if leads { lead } else { companion },
            }
        };
        let holds_leader = leader.is_some_and(|l| unit.1.contains(&l));
        match unit.0 {
            Some(Simultaneity::Together) => {
                let all = unit.1.iter().map(|a| term(a)).collect();
                if holds_leader {
                    vec![all]
                } else {
                    vec![vec![], all]
                }
            }
            _ if holds_leader => vec![vec![term(leader.unwrap_or_default())]],
            _ => std::iter::once(vec![])
                .chain(unit.1.iter().map(|a| vec![term(a)]))
                .collect(),
        }
    }

    fn permanent_terms(block: &[(&str, f64, f64)], unfavourable: bool) -> Vec<Term> {
        block
            .iter()
            .map(|(a, u, f)| Term {
                action: (*a).to_owned(),
                role: if unfavourable {
                    Role::Unfavourable
                } else {
                    Role::Favourable
                },
                factor: if unfavourable { *u } else { *f },
            })
            .collect()
    }

    fn finish(&self, mut terms: Vec<Term>) -> Combination {
        // Zero factors stay visible only for permanent actions.
        terms
            .retain(|t| t.factor != 0.0 || matches!(t.role, Role::Unfavourable | Role::Favourable));
        Combination {
            id: String::new(),
            rule: self.rule.name.clone(),
            kind: self.rule.kind,
            terms,
        }
    }

    /// Size of the full enumeration before removing equal combinations.
    pub fn count(&self) -> f64 {
        let permanent = 2f64.powi(i32::try_from(self.permanent.len()).unwrap_or(i32::MAX));
        let variable: f64 = self
            .leaders()
            .iter()
            .map(|l| {
                self.units
                    .iter()
                    .map(|u| self.options(u, *l).len() as f64)
                    .product::<f64>()
            })
            .sum();
        // One extra for the permanent actions alone.
        permanent * (variable + 1.0) * self.exceptional_choices().len() as f64
    }

    /// Every combination allowed, without repetition and in a stable order.
    pub fn enumerate(&self) -> Result<Vec<Combination>, Refusal> {
        if self.count() > MAX_COMBINATIONS as f64 {
            return Err(refusal(
                "combination_limit",
                format!(
                    "Regra '{}': a enumeração completa teria {:.0} combinações (máximo {MAX_COMBINATIONS}). Use a enumeração otimizada ou declare grupos de simultaneidade.",
                    self.rule.name,
                    self.count()
                ),
            ));
        }
        let mut permanents = vec![Vec::new()];
        for block in &self.permanent {
            permanents = permanents
                .into_iter()
                .flat_map(|p| {
                    [true, false].map(|u| {
                        let mut v: Vec<Term> = p.clone();
                        v.extend(Self::permanent_terms(block, u));
                        v
                    })
                })
                .collect();
        }
        let mut variables = vec![Vec::new()];
        for leader in self.leaders() {
            let mut sets = vec![Vec::new()];
            for unit in &self.units {
                let options = self.options(unit, leader);
                sets = sets
                    .iter()
                    .flat_map(|s| {
                        options.iter().map(move |o| {
                            let mut v: Vec<Term> = s.clone();
                            v.extend(o.iter().cloned());
                            v
                        })
                    })
                    .collect();
            }
            variables.extend(sets);
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for x in self.exceptional_choices() {
            for p in &permanents {
                for v in &variables {
                    let mut terms = p.clone();
                    if let Some((a, factor)) = x {
                        terms.push(Term {
                            action: a.to_owned(),
                            role: Role::Exceptional,
                            factor,
                        });
                    }
                    terms.extend(v.iter().cloned());
                    let c = self.finish(terms);
                    if seen.insert(signature(&c)) {
                        out.push(c);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Combination that gives the largest (`maximum`) or smallest value of a
    /// linear response, found choice by choice: with the leader fixed, the
    /// blocks and units are independent. Same extreme as the enumeration.
    pub fn governing(&self, response: &BTreeMap<String, f64>, maximum: bool) -> Combination {
        let sign = if maximum { 1.0 } else { -1.0 };
        let effect = |terms: &[Term]| -> f64 {
            terms
                .iter()
                .map(|t| sign * t.factor * response.get(&t.action).copied().unwrap_or(0.0))
                .sum()
        };
        let best = |options: Vec<Vec<Term>>| {
            options
                .into_iter()
                .fold(None, |best: Option<(f64, Vec<Term>)>, o| {
                    let e = effect(&o);
                    match best {
                        Some(b) if b.0 >= e => Some(b),
                        _ => Some((e, o)),
                    }
                })
        };
        let mut terms = Vec::new();
        for block in &self.permanent {
            if let Some((_, t)) = best(vec![
                Self::permanent_terms(block, true),
                Self::permanent_terms(block, false),
            ]) {
                terms.extend(t);
            }
        }
        let x = self
            .exceptional_choices()
            .into_iter()
            .map(|x| {
                x.map_or_else(Vec::new, |(a, factor)| {
                    vec![Term {
                        action: a.to_owned(),
                        role: Role::Exceptional,
                        factor,
                    }]
                })
            })
            .collect();
        if let Some((_, t)) = best(x) {
            terms.extend(t);
        }
        // Without variable actions, or each leader with its best companions.
        let mut variables = vec![Vec::new()];
        for leader in self.leaders() {
            variables.push(
                self.units
                    .iter()
                    .filter_map(|u| best(self.options(u, leader)))
                    .flat_map(|b| b.1)
                    .collect(),
            );
        }
        if let Some((_, t)) = best(variables) {
            terms.extend(t);
        }
        self.finish(terms)
    }
}

/// Factors only: two combinations with the same factors are the same.
pub fn signature(c: &Combination) -> Vec<(String, u64)> {
    let mut s: Vec<_> = c
        .terms
        .iter()
        .map(|t| (t.action.clone(), t.factor.to_bits()))
        .collect();
    s.sort();
    s
}

/// Numbers the combinations in the order given.
pub fn number(combinations: &mut [Combination]) {
    for (k, c) in combinations.iter_mut().enumerate() {
        c.id = format!("C{:05}", k + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declared::NormReference;

    fn c(value: f64) -> Coefficient {
        Coefficient {
            value,
            reference: NormReference {
                norm: "Norma do ensaio".into(),
                edition: "2026".into(),
                item: "tabela fictícia".into(),
                condition: "ensaio do Prumo".into(),
                informed_by: "teste".into(),
            },
        }
    }

    fn action(id: &str, category: ActionCategory, variability: Variability) -> CombinedAction {
        CombinedAction {
            id: id.into(),
            name: id.into(),
            category,
            variability,
            duration: LoadDuration::Short,
        }
    }

    fn rule(grouping: PermanentGrouping) -> CombinationRule {
        let variable = |category, lead, psi| VariableFactors {
            category,
            durations: vec![],
            leading: vec![c(lead)],
            companion: vec![c(lead), c(psi)],
        };
        CombinationRule {
            name: "última".into(),
            kind: CombinationKind::UltimateNormal,
            permanent_grouping: grouping,
            permanent: vec![PermanentFactors {
                category: ActionCategory::SelfWeight,
                unfavourable: c(1.3),
                favourable: c(0.9),
            }],
            variable: vec![
                variable(ActionCategory::Occupancy, 1.5, 0.7),
                variable(ActionCategory::Wind, 1.6, 0.5),
                variable(ActionCategory::Liquid, 1.2, 0.8),
            ],
            exceptional: vec![],
        }
    }

    use ActionCategory::{Exceptional as Exc, Liquid, Occupancy, SelfWeight, Wind};
    use Variability::{Exceptional, Permanent, Variable};

    fn values(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(a, v)| ((*a).to_owned(), *v)).collect()
    }

    /// Exemplo à mão: G = 100, Q = 40, W = 30 →
    /// max(1,3·100 + 1,5·40 + 1,6·0,5·30; 1,3·100 + 1,6·30 + 1,5·0,7·40) = 220.
    #[test]
    fn leading_action_matches_the_hand_example() {
        let actions = [
            action("G", SelfWeight, Permanent),
            action("Q", Occupancy, Variable),
            action("W", Wind, Variable),
        ];
        let r = rule(PermanentGrouping::Together);
        let plan = Plan::new(&r, &actions, &[]).unwrap();
        let all = plan.enumerate().unwrap();
        // {só G} + {Q} + {W} + {Q com W} + {W com Q}, com G desfavorável ou favorável.
        assert_eq!(all.len(), 10);
        let v = values(&[("G", 100.0), ("Q", 40.0), ("W", 30.0)]);
        let max = all.iter().map(|c| c.value(&v)).fold(f64::MIN, f64::max);
        assert!((max - 220.0).abs() < 1e-12, "{max}");
        // Vento que levanta: 0,9·100 − 1,6·90 = −54, sem a sobrecarga.
        let up = values(&[("G", 100.0), ("Q", 40.0), ("W", -90.0)]);
        let g = plan.governing(&up, false);
        assert!((g.value(&up) + 54.0).abs() < 1e-12);
        assert!(g.terms.iter().all(|t| t.action != "Q"));
        assert_eq!(g.terms[0].role, Role::Favourable);
    }

    /// Reservatório cheio ou vazio e vento em quatro direções nunca se somam.
    #[test]
    fn exclusive_and_joint_groups_are_respected() {
        let actions = [
            action("G", SelfWeight, Permanent),
            action("cheio", Liquid, Variable),
            action("meio", Liquid, Variable),
            action("w1", Wind, Variable),
            action("w2", Wind, Variable),
            action("q1", Occupancy, Variable),
            action("q2", Occupancy, Variable),
        ];
        let groups = [
            SimultaneityGroup {
                id: "agua".into(),
                kind: Simultaneity::Exclusive,
                actions: vec!["cheio".into(), "meio".into()],
            },
            SimultaneityGroup {
                id: "vento".into(),
                kind: Simultaneity::Exclusive,
                actions: vec!["w1".into(), "w2".into()],
            },
            SimultaneityGroup {
                id: "par".into(),
                kind: Simultaneity::Together,
                actions: vec!["q1".into(), "q2".into()],
            },
        ];
        let r = rule(PermanentGrouping::Together);
        let all = Plan::new(&r, &actions, &groups)
            .unwrap()
            .enumerate()
            .unwrap();
        for c in &all {
            let has = |a: &str| c.terms.iter().any(|t| t.action == a);
            assert!(!(has("cheio") && has("meio")) && !(has("w1") && has("w2")));
            assert_eq!(has("q1"), has("q2"));
            assert!(c.terms.iter().filter(|t| t.role == Role::Leading).count() <= 1);
        }
        assert!(
            all.iter().any(|c| c.terms.len() == 1),
            "estrutura vazia presente"
        );
    }

    /// Contra todas as combinações, em respostas pseudoaleatórias: a busca
    /// otimizada acha o mesmo extremo e sempre uma combinação da lista.
    #[test]
    fn optimised_search_never_loses_the_governing_case() {
        let mut state = 7_u64;
        let mut random = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 40) as f64 / f64::from(1u32 << 23) - 1.0
        };
        let actions = [
            action("G1", SelfWeight, Permanent),
            action("G2", SelfWeight, Permanent),
            action("a", Occupancy, Variable),
            action("b", Occupancy, Variable),
            action("c", Liquid, Variable),
            action("d", Liquid, Variable),
            action("e", Wind, Variable),
            action("f", Wind, Variable),
            action("x", Exc, Exceptional),
            action("y", Exc, Exceptional),
        ];
        let groups = [
            SimultaneityGroup {
                id: "1".into(),
                kind: Simultaneity::Exclusive,
                actions: vec!["e".into(), "f".into()],
            },
            SimultaneityGroup {
                id: "2".into(),
                kind: Simultaneity::Together,
                actions: vec!["c".into(), "d".into()],
            },
        ];
        let mut exceptional = rule(PermanentGrouping::Independent);
        exceptional.kind = CombinationKind::UltimateExceptional;
        exceptional.exceptional = vec![ExceptionalFactors {
            category: Exc,
            factor: c(1.0),
        }];
        for r in [
            rule(PermanentGrouping::Independent),
            rule(PermanentGrouping::Together),
            exceptional,
        ] {
            let plan = Plan::new(&r, &actions, &groups).unwrap();
            let all = plan.enumerate().unwrap();
            assert!(plan.count() >= all.len() as f64);
            let signatures: BTreeSet<_> = all.iter().map(signature).collect();
            for _ in 0..500 {
                let v: BTreeMap<_, _> = actions.iter().map(|a| (a.id.clone(), random())).collect();
                for maximum in [true, false] {
                    let sign = if maximum { 1.0 } else { -1.0 };
                    let exact = all
                        .iter()
                        .map(|c| sign * c.value(&v))
                        .fold(f64::MIN, f64::max);
                    let g = plan.governing(&v, maximum);
                    assert!((sign * g.value(&v) - exact).abs() < 1e-12);
                    assert!(signatures.contains(&signature(&g)));
                }
            }
        }
    }

    #[test]
    fn missing_or_unreferenced_factors_are_refused() {
        let r = rule(PermanentGrouping::Together);
        let storage = [action("G", ActionCategory::Storage, Variable)];
        assert_eq!(
            Plan::new(&r, &storage, &[]).err().unwrap().code,
            "combination_factor_missing"
        );
        let mut bad = r.clone();
        bad.permanent[0].favourable.reference.edition = " ".into();
        let g = [action("G", SelfWeight, Permanent)];
        assert_eq!(
            Plan::new(&bad, &g, &[]).err().unwrap().code,
            "combination_rule_invalid"
        );
        let groups = [SimultaneityGroup {
            id: "1".into(),
            kind: Simultaneity::Exclusive,
            actions: vec!["G".into(), "G".into()],
        }];
        assert_eq!(
            Plan::new(&r, &g, &groups).err().unwrap().code,
            "simultaneity_not_variable"
        );
        let many: Vec<_> = (0..30)
            .map(|k| action(&format!("q{k}"), Occupancy, Variable))
            .collect();
        let plan = Plan::new(&r, &many, &[]).unwrap();
        assert_eq!(plan.enumerate().unwrap_err().code, "combination_limit");
        let v = many.iter().map(|a| (a.id.clone(), 1.0)).collect();
        assert!((plan.governing(&v, true).value(&v) - (1.5 + 29.0 * 1.5 * 0.7)).abs() < 1e-9);
    }

    /// Coeficiente por duração: a mesma categoria com linhas distintas.
    #[test]
    fn duration_selects_the_factor() {
        let mut r = rule(PermanentGrouping::Together);
        r.variable = vec![
            VariableFactors {
                category: Occupancy,
                durations: vec![LoadDuration::Long],
                leading: vec![c(2.0)],
                companion: vec![c(1.0)],
            },
            VariableFactors {
                category: Occupancy,
                durations: vec![LoadDuration::Short, LoadDuration::Medium],
                leading: vec![c(1.5)],
                companion: vec![c(1.0)],
            },
        ];
        let mut a = [action("Q", Occupancy, Variable)];
        let v = values(&[("Q", 1.0)]);
        assert_eq!(
            Plan::new(&r, &a, &[])
                .unwrap()
                .governing(&v, true)
                .value(&v),
            1.5
        );
        a[0].duration = LoadDuration::Long;
        assert_eq!(
            Plan::new(&r, &a, &[])
                .unwrap()
                .governing(&v, true)
                .value(&v),
            2.0
        );
        a[0].duration = LoadDuration::Instantaneous;
        assert!(Plan::new(&r, &a, &[]).is_err());
        r.variable[1].durations.push(LoadDuration::Long);
        assert!(r.error().is_some());
    }
}
