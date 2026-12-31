//! One verification, always in the same form: element, combination, demand,
//! limit, unit, utilisation, method, normative item, hypotheses and state.
use crate::declared::{Coefficient, NormReference};
use serde::{Deserialize, Serialize};

/// States of docs/NORMAS.md. "Outdated" belongs to the report that carries
/// the verification, because it depends on the project of now.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Satisfies,
    NotApplicable,
    NotCalculated,
    IncompleteData,
    OutOfDomain,
    NotConverged,
    DoesNotSatisfy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    pub name: String,
    /// Identity of the member, storey or section.
    pub element: String,
    pub combination: String,
    /// Position along the member (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    pub unit: String,
    /// At most 1 satisfies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilisation: Option<f64>,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<NormReference>,
    pub state: CheckState,
    /// Why it is blocked, or what the user has to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Verification {
    fn new(name: &str, element: &str, combination: &str, unit: &str, method: &str) -> Self {
        Self {
            name: name.into(),
            element: element.into(),
            combination: combination.into(),
            x_m: None,
            demand: None,
            limit: None,
            unit: unit.into(),
            utilisation: None,
            method: method.into(),
            reference: None,
            state: CheckState::NotCalculated,
            note: None,
        }
    }
    fn judged(mut self, demand: f64, limit: f64, utilisation: f64) -> Self {
        self.demand = Some(demand);
        self.limit = Some(limit);
        if utilisation.is_finite() {
            self.utilisation = Some(utilisation);
        }
        // Exact comparison: rounding for display never changes the decision.
        self.state = if utilisation <= 1.0 {
            CheckState::Satisfies
        } else {
            CheckState::DoesNotSatisfy
        };
        self
    }
    /// `|demand| ≤ limit`.
    pub fn at_most(
        name: &str,
        element: &str,
        combination: &str,
        demand: f64,
        limit: f64,
        unit: &str,
        method: &str,
    ) -> Self {
        let u = if demand == 0.0 {
            0.0
        } else {
            demand.abs() / limit
        };
        Self::new(name, element, combination, unit, method).judged(
            demand,
            limit,
            if limit < 0.0 { f64::INFINITY } else { u },
        )
    }
    /// `value ≥ limit`: the demand is the limit.
    pub fn at_least(
        name: &str,
        element: &str,
        combination: &str,
        value: f64,
        limit: f64,
        unit: &str,
        method: &str,
    ) -> Self {
        let u = if limit <= 0.0 {
            0.0
        } else if value <= 0.0 {
            f64::INFINITY
        } else {
            limit / value
        };
        Self::new(name, element, combination, unit, method).judged(value, limit, u)
    }
    pub fn blocked(
        name: &str,
        element: &str,
        combination: &str,
        state: CheckState,
        note: impl Into<String>,
    ) -> Self {
        let mut v = Self::new(name, element, combination, "", "");
        v.state = state;
        v.note = Some(note.into());
        v
    }
    #[must_use]
    pub fn by(mut self, c: &Coefficient) -> Self {
        self.reference = Some(c.reference.clone());
        self
    }
    #[must_use]
    pub fn at(mut self, x_m: f64) -> Self {
        self.x_m = Some(x_m);
        self
    }
    #[must_use]
    pub fn noted(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

/// Worst state: one blocked mandatory verification blocks the whole.
pub fn overall(v: &[Verification]) -> CheckState {
    v.iter()
        .map(|v| v.state)
        .filter(|s| *s != CheckState::NotApplicable)
        .max()
        .unwrap_or(if v.is_empty() {
            CheckState::NotCalculated
        } else {
            CheckState::NotApplicable
        })
}

/// Keeps the governing one of each (name, element): worst state first, then
/// largest utilisation.
pub fn governing(all: Vec<Verification>) -> Vec<Verification> {
    let mut out: Vec<Verification> = Vec::new();
    let mut index = std::collections::BTreeMap::new();
    for v in all {
        let key = (v.name.clone(), v.element.clone());
        let Some(k) = index.get(&key).copied() else {
            index.insert(key, out.len());
            out.push(v);
            continue;
        };
        let best: &Verification = &out[k];
        let u = |v: &Verification| {
            v.utilisation
                .unwrap_or(if v.state == CheckState::DoesNotSatisfy {
                    f64::INFINITY
                } else {
                    -1.0
                })
        };
        if (v.state, u(&v)).partial_cmp(&(best.state, u(best))) == Some(std::cmp::Ordering::Greater)
        {
            out[k] = v;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_is_exact_at_the_limit_and_blocks_win() {
        let v = |d| Verification::at_most("a", "e", "c", d, 2.0, "m", "x");
        assert_eq!(v(2.0).state, CheckState::Satisfies);
        assert_eq!(v(-2.000_000_000_001).state, CheckState::DoesNotSatisfy);
        assert_eq!(
            Verification::at_least("a", "e", "c", 0.0, 1.0, "m", "x").state,
            CheckState::DoesNotSatisfy
        );
        assert!(
            Verification::at_least("a", "e", "c", 0.0, 1.0, "m", "x")
                .utilisation
                .is_none()
        );
        let blocked = Verification::blocked("b", "e", "c", CheckState::OutOfDomain, "fora");
        assert_eq!(overall(&[v(1.0), blocked.clone()]), CheckState::OutOfDomain);
        assert_eq!(overall(&[]), CheckState::NotCalculated);
        let g = governing(vec![v(1.0), v(1.9), blocked, v(1.5)]);
        assert_eq!((g.len(), g[0].demand), (2, Some(1.9)));
    }
}
