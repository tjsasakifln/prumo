//! Sparse symmetric assembly, reverse Cuthill-McKee ordering and a skyline
//! (variable band, column profile) LDLᵀ factorization written for the Prumo.
//!
//! The factorization never modifies a pivot to make it positive. A pivot
//! d_j ≤ tol·K_jj is reported with its equation; diagnosis may continue only to
//! locate further independent mechanisms, and no solution is produced then.
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};

/// Symmetric matrix as merged triplets (row ≤ col stored once).
#[derive(Clone, Debug, Default)]
pub struct SymmetricTriplets {
    size: usize,
    entries: BTreeMap<(usize, usize), f64>,
}

impl SymmetricTriplets {
    pub fn new(size: usize) -> Self {
        Self {
            size,
            entries: BTreeMap::new(),
        }
    }
    pub fn size(&self) -> usize {
        self.size
    }
    /// Adds `value` at (row, col) of the full symmetric matrix. Off-diagonal
    /// contributions must be added once per ordered pair (row < col) or the
    /// caller must add only the upper triangle; `add_block` handles this.
    pub fn add_upper(&mut self, row: usize, col: usize, value: f64) {
        if value == 0.0 {
            return;
        }
        let key = if row <= col { (row, col) } else { (col, row) };
        *self.entries.entry(key).or_insert(0.0) += value;
    }
    pub fn get(&self, row: usize, col: usize) -> f64 {
        let key = if row <= col { (row, col) } else { (col, row) };
        self.entries.get(&key).copied().unwrap_or(0.0)
    }
    pub fn entries(&self) -> impl Iterator<Item = (usize, usize, f64)> + '_ {
        self.entries.iter().map(|(&(r, c), &v)| (r, c, v))
    }
    pub fn nonzeros(&self) -> usize {
        self.entries.len()
    }
    /// y = A x for the full symmetric matrix.
    pub fn multiply(&self, x: &[f64]) -> Vec<f64> {
        let mut y = vec![0.0; self.size];
        for (&(r, c), &v) in &self.entries {
            y[r] += v * x[c];
            if r != c {
                y[c] += v * x[r];
            }
        }
        y
    }
    /// Infinity norm of S A S with S = diag(scale).
    pub fn scaled_norm_inf(&self, scale: &[f64]) -> f64 {
        let mut rows = vec![0.0; self.size];
        for (&(r, c), &v) in &self.entries {
            let value = (v * scale[r] * scale[c]).abs();
            rows[r] += value;
            if r != c {
                rows[c] += value;
            }
        }
        rows.into_iter().fold(0.0, f64::max)
    }
    /// Infinity norm (= 1-norm for symmetric matrices).
    pub fn norm_inf(&self) -> f64 {
        let mut rows = vec![0.0; self.size];
        for (&(r, c), &v) in &self.entries {
            rows[r] += v.abs();
            if r != c {
                rows[c] += v.abs();
            }
        }
        rows.into_iter().fold(0.0, f64::max)
    }
    pub fn diagonal(&self) -> Vec<f64> {
        let mut d = vec![0.0; self.size];
        for (&(r, c), &v) in &self.entries {
            if r == c {
                d[r] = v;
            }
        }
        d
    }
}

/// Reverse Cuthill-McKee permutation: `order[new] = old`.
pub fn reverse_cuthill_mckee(matrix: &SymmetricTriplets) -> Vec<usize> {
    let n = matrix.size();
    let mut adjacency = vec![Vec::new(); n];
    for (r, c, _) in matrix.entries() {
        if r != c {
            adjacency[r].push(c);
            adjacency[c].push(r);
        }
    }
    for list in &mut adjacency {
        list.sort_unstable();
        list.dedup();
    }
    let degree: Vec<usize> = adjacency.iter().map(Vec::len).collect();
    let mut visited = vec![false; n];
    let mut order = Vec::with_capacity(n);
    // Deterministic start: unvisited vertex of minimum degree (lowest index on ties),
    // improved to a pseudo-peripheral vertex by repeated level structures.
    while let Some(seed) = (0..n)
        .filter(|&v| !visited[v])
        .min_by_key(|&v| (degree[v], v))
    {
        let start = pseudo_peripheral(seed, &adjacency, &degree, &visited);
        let mut queue = VecDeque::from([start]);
        visited[start] = true;
        while let Some(v) = queue.pop_front() {
            order.push(v);
            let mut next: Vec<usize> = adjacency[v]
                .iter()
                .copied()
                .filter(|&w| !visited[w])
                .collect();
            next.sort_by_key(|&w| (degree[w], w));
            for w in next {
                visited[w] = true;
                queue.push_back(w);
            }
        }
    }
    order.reverse();
    order
}

fn levels(start: usize, adjacency: &[Vec<usize>], blocked: &[bool]) -> (usize, Vec<usize>) {
    let mut depth = vec![usize::MAX; adjacency.len()];
    depth[start] = 0;
    let mut queue = VecDeque::from([start]);
    let mut last_level = vec![start];
    let mut height = 0;
    while let Some(v) = queue.pop_front() {
        for &w in &adjacency[v] {
            if !blocked[w] && depth[w] == usize::MAX {
                depth[w] = depth[v] + 1;
                if depth[w] > height {
                    height = depth[w];
                    last_level.clear();
                }
                if depth[w] == height {
                    last_level.push(w);
                }
                queue.push_back(w);
            }
        }
    }
    (height, last_level)
}

fn pseudo_peripheral(
    seed: usize,
    adjacency: &[Vec<usize>],
    degree: &[usize],
    blocked: &[bool],
) -> usize {
    let mut current = seed;
    let (mut height, mut last) = levels(current, adjacency, blocked);
    for _ in 0..8 {
        let Some(&candidate) = last.iter().min_by_key(|&&v| (degree[v], v)) else {
            break;
        };
        let (next_height, next_last) = levels(candidate, adjacency, blocked);
        if next_height <= height {
            break;
        }
        current = candidate;
        height = next_height;
        last = next_last;
    }
    current
}

/// Column heights of the permuted matrix: first row index of each column.
pub fn profile(matrix: &SymmetricTriplets, inverse: &[usize]) -> Vec<usize> {
    let mut first: Vec<usize> = (0..matrix.size()).collect();
    for (r, c, _) in matrix.entries() {
        let (a, b) = (inverse[r], inverse[c]);
        let (row, col) = if a <= b { (a, b) } else { (b, a) };
        first[col] = first[col].min(row);
    }
    first
}

/// Number of stored coefficients of a skyline with the given first rows.
pub fn profile_entries(first: &[usize]) -> usize {
    first
        .iter()
        .enumerate()
        .map(|(column, &row)| column - row + 1)
        .sum()
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZeroPivot {
    /// Equation in the original (unpermuted) numbering.
    pub equation: usize,
    /// d_j / K_jj at detection (≤ tolerance; may be negative).
    pub relative_pivot: f64,
    /// Null vector in the original numbering, max-norm 1.
    pub mode: Vec<f64>,
}

#[derive(Debug)]
pub enum FactorOutcome {
    Factored(SkylineFactor),
    Singular(Vec<ZeroPivot>),
    Cancelled,
}

/// LDLᵀ factor in skyline storage of the permuted matrix.
#[derive(Clone, Debug)]
pub struct SkylineFactor {
    order: Vec<usize>,
    inverse: Vec<usize>,
    first: Vec<usize>,
    start: Vec<usize>,
    /// Column-wise: L entries (unit lower, stored as Lᵀ columns) and d on the diagonal.
    values: Vec<f64>,
    /// Largest K_jj / d_j.
    pub max_pivot_ratio: f64,
    /// Negative pivots d_j (only possible with [`factor_indefinite`]): their
    /// number equals the number of negative eigenvalues of the matrix.
    pub negative_pivots: usize,
}

impl SkylineFactor {
    pub fn size(&self) -> usize {
        self.order.len()
    }
    /// Solves A x = b (original numbering).
    pub fn solve(&self, rhs: &[f64]) -> Vec<f64> {
        let n = self.size();
        let mut y: Vec<f64> = (0..n).map(|i| rhs[self.order[i]]).collect();
        // Forward: L z = y, L unit lower with L[j][i] = U[i][j] stored in column j.
        for j in 0..n {
            let (fj, sj) = (self.first[j], self.start[j]);
            let column = &self.values[sj..sj + j - fj];
            let sum: f64 = column.iter().zip(&y[fj..j]).map(|(l, v)| l * v).sum();
            y[j] -= sum;
        }
        for (j, value) in y.iter_mut().enumerate() {
            *value /= self.values[self.start[j] + j - self.first[j]];
        }
        // Backward: Lᵀ x = z, column oriented.
        for j in (0..n).rev() {
            let xj = y[j];
            let (fj, sj) = (self.first[j], self.start[j]);
            let column = &self.values[sj..sj + j - fj];
            for (value, l) in y[fj..j].iter_mut().zip(column) {
                *value -= l * xj;
            }
        }
        let mut x = vec![0.0; n];
        for (new, &old) in self.order.iter().enumerate() {
            x[old] = y[new];
        }
        x
    }
    pub fn inverse_permutation(&self) -> &[usize] {
        &self.inverse
    }
}

/// Factor the symmetric matrix with the given ordering (`order[new] = old`).
/// Zero pivots are located; when `continue_after_zero` the column is treated as
/// removed (diagnosis only) to find up to `max_modes` independent mechanisms.
pub fn factor(
    matrix: &SymmetricTriplets,
    order: Vec<usize>,
    pivot_tolerance: f64,
    max_modes: usize,
    cancel: &AtomicBool,
) -> FactorOutcome {
    factor_with(matrix, order, pivot_tolerance, max_modes, cancel, false)
}

/// As [`factor`], for tangent matrices of the nonlinear analysis (PRU-027),
/// which may be indefinite beyond a limit point or on a softening branch: a
/// pivot is zero when |d_j| ≤ tol·|K_jj|; negative pivots are counted and
/// reported, never modified. Without pivoting the factorization of an
/// indefinite matrix may lose accuracy; the caller checks the residual.
pub fn factor_indefinite(
    matrix: &SymmetricTriplets,
    order: Vec<usize>,
    pivot_tolerance: f64,
    max_modes: usize,
    cancel: &AtomicBool,
) -> FactorOutcome {
    factor_with(matrix, order, pivot_tolerance, max_modes, cancel, true)
}

fn factor_with(
    matrix: &SymmetricTriplets,
    order: Vec<usize>,
    pivot_tolerance: f64,
    max_modes: usize,
    cancel: &AtomicBool,
    indefinite: bool,
) -> FactorOutcome {
    let n = matrix.size();
    let mut inverse = vec![0; n];
    for (new, &old) in order.iter().enumerate() {
        inverse[old] = new;
    }
    let first = profile(matrix, &inverse);
    let mut start = Vec::with_capacity(n + 1);
    let mut total = 0;
    for (column, &row) in first.iter().enumerate() {
        start.push(total);
        total += column - row + 1;
    }
    start.push(total);
    let mut values = vec![0.0; total];
    for (r, c, v) in matrix.entries() {
        let (a, b) = (inverse[r], inverse[c]);
        let (row, col) = if a <= b { (a, b) } else { (b, a) };
        values[start[col] + row - first[col]] += v;
    }
    let original_diagonal: Vec<f64> = (0..n).map(|j| values[start[j] + j - first[j]]).collect();
    let mut removed = vec![false; n];
    let mut zero = Vec::new();
    let mut max_ratio: f64 = 1.0;
    let mut negative = 0;
    for j in 0..n {
        if j % 64 == 0 && cancel.load(Ordering::Acquire) {
            return FactorOutcome::Cancelled;
        }
        let fj = first[j];
        let sj = start[j];
        // g_ij = a_ij − Σ_k L_ki g_kj   for i in fj..j (Crout, column form).
        for i in fj..j {
            let fi = first[i];
            let si = start[i];
            let from = fi.max(fj);
            let mut sum = values[sj + i - fj];
            for k in from..i {
                sum -= values[si + k - fi] * values[sj + k - fj];
            }
            values[sj + i - fj] = sum;
        }
        // l_ij = g_ij / d_i ; d_j = a_jj − Σ l_ij g_ij
        let mut d = values[sj + j - fj];
        for i in fj..j {
            let g = values[sj + i - fj];
            let di = values[start[i] + i - first[i]];
            let l = if removed[i] { 0.0 } else { g / di };
            d -= l * g;
            values[sj + i - fj] = l;
        }
        let scale = original_diagonal[j].abs();
        let relative = if scale > 0.0 { d / scale } else { d };
        let accepted = if indefinite {
            relative.abs() > pivot_tolerance
        } else {
            relative > pivot_tolerance
        };
        if !(d.is_finite() && scale > 0.0 && accepted) {
            removed[j] = true;
            // Null vector x with x_j = 1: Lᵀ x = e_j restricted to the leading block.
            let mut x = vec![0.0; j + 1];
            x[j] = 1.0;
            for col in (0..=j).rev() {
                let xc = x[col];
                if xc == 0.0 {
                    continue;
                }
                for i in first[col]..col {
                    if !removed[i] || i == j {
                        x[i] -= values[start[col] + i - first[col]] * xc;
                    }
                }
            }
            let mut mode = vec![0.0; n];
            let max = x
                .iter()
                .fold(0.0_f64, |m, v| m.max(v.abs()))
                .max(f64::MIN_POSITIVE);
            for (new, value) in x.into_iter().enumerate() {
                mode[order[new]] = value / max;
            }
            zero.push(ZeroPivot {
                equation: order[j],
                relative_pivot: if relative.is_finite() { relative } else { 0.0 },
                mode,
            });
            // Diagnosis continues as if this equation were restrained. A unit
            // diagonal keeps the arithmetic finite; with `removed` its column
            // multipliers are zero, so no stiffness reaches the other equations.
            values[sj + j - fj] = 1.0;
            if zero.len() >= max_modes {
                return FactorOutcome::Singular(zero);
            }
            continue;
        }
        max_ratio = max_ratio.max(scale / d.abs());
        negative += usize::from(d < 0.0);
        values[sj + j - fj] = d;
    }
    if !zero.is_empty() {
        return FactorOutcome::Singular(zero);
    }
    FactorOutcome::Factored(SkylineFactor {
        order,
        inverse,
        first,
        start: start[..n].to_vec(),
        values,
        max_pivot_ratio: max_ratio,
        negative_pivots: negative,
    })
}

/// Hager-Higham estimate of ‖(S A S)⁻¹‖₁ using the factorization of the
/// symmetric A, with the diagonal scaling S = diag(scale).
pub fn inverse_norm_estimate(factor: &SkylineFactor, scale: &[f64]) -> f64 {
    let n = factor.size();
    let solve = |x: &[f64]| -> Vec<f64> {
        let y: Vec<f64> = x.iter().zip(scale).map(|(v, s)| v / s).collect();
        factor
            .solve(&y)
            .into_iter()
            .zip(scale)
            .map(|(v, s)| v / s)
            .collect()
    };
    if n == 0 {
        return 0.0;
    }
    let mut x = vec![1.0 / n as f64; n];
    let mut estimate = 0.0;
    let mut last_index = usize::MAX;
    for _ in 0..5 {
        let y = solve(&x);
        let norm: f64 = y.iter().map(|v| v.abs()).sum();
        if norm <= estimate {
            break;
        }
        estimate = norm;
        let signs: Vec<f64> = y
            .iter()
            .map(|v| if *v >= 0.0 { 1.0 } else { -1.0 })
            .collect();
        let z = solve(&signs);
        let (index, max) = z.iter().enumerate().fold((0, 0.0_f64), |(bi, bm), (i, v)| {
            if v.abs() > bm { (i, v.abs()) } else { (bi, bm) }
        });
        let ztx: f64 = z.iter().zip(&x).map(|(a, b)| a * b).sum();
        if max <= ztx || index == last_index {
            break;
        }
        last_index = index;
        x = vec![0.0; n];
        x[index] = 1.0;
    }
    // Higham's alternating-sign safeguard.
    let alt: Vec<f64> = (0..n)
        .map(|i| {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            sign * (1.0 + i as f64 / (n.max(2) - 1) as f64)
        })
        .collect();
    let y = solve(&alt);
    let alt_estimate = 2.0 * y.iter().map(|v| v.abs()).sum::<f64>() / (3.0 * n as f64);
    estimate.max(alt_estimate)
}

/// Inertia count of a symmetric (possibly indefinite) matrix by LDLᵀ without
/// pivoting (Sylvester's law of inertia): the number of negative pivots equals
/// the number of negative eigenvalues when no pivot vanishes. Used by the
/// Sturm checks of the modal analysis (PRU-028) on K − σM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inertia {
    /// Every pivot was clear of zero: number of negative pivots.
    Counted {
        negative: usize,
    },
    /// A pivot |d_j| ≤ tolerance · max|a_ij| of its column: σ is (nearly) an
    /// eigenvalue and the count is not reliable. The caller moves σ.
    NearSingular,
    Cancelled,
}

/// Stored coefficients of the skyline of `matrix` under `order`, before any
/// allocation, so that the caller can refuse a factorization above its budget.
pub fn profile_size(matrix: &SymmetricTriplets, order: &[usize]) -> usize {
    let mut inverse = vec![0; matrix.size()];
    for (new, &old) in order.iter().enumerate() {
        inverse[old] = new;
    }
    profile_entries(&profile(matrix, &inverse))
}

/// Counts the negative pivots of the LDLᵀ factorization of `matrix` without
/// pivoting. Nothing is modified to keep the arithmetic going: a vanishing
/// pivot yields [`Inertia::NearSingular`].
pub fn negative_pivots(
    matrix: &SymmetricTriplets,
    order: &[usize],
    tolerance: f64,
    cancel: &AtomicBool,
) -> Inertia {
    let n = matrix.size();
    let mut inverse = vec![0; n];
    for (new, &old) in order.iter().enumerate() {
        inverse[old] = new;
    }
    let first = profile(matrix, &inverse);
    let mut start = Vec::with_capacity(n + 1);
    let mut total = 0;
    for (column, &row) in first.iter().enumerate() {
        start.push(total);
        total += column - row + 1;
    }
    let mut values = vec![0.0; total];
    let mut column_scale = vec![0.0_f64; n];
    for (r, c, v) in matrix.entries() {
        let (a, b) = (inverse[r], inverse[c]);
        let (row, col) = if a <= b { (a, b) } else { (b, a) };
        values[start[col] + row - first[col]] += v;
    }
    for j in 0..n {
        for i in first[j]..=j {
            let v = values[start[j] + i - first[j]].abs();
            column_scale[j] = column_scale[j].max(v);
            column_scale[i] = column_scale[i].max(v);
        }
    }
    let mut negative = 0;
    for j in 0..n {
        if j % 64 == 0 && cancel.load(Ordering::Acquire) {
            return Inertia::Cancelled;
        }
        let fj = first[j];
        let sj = start[j];
        for i in fj..j {
            let fi = first[i];
            let si = start[i];
            let from = fi.max(fj);
            let mut sum = values[sj + i - fj];
            for k in from..i {
                sum -= values[si + k - fi] * values[sj + k - fj];
            }
            values[sj + i - fj] = sum;
        }
        let mut d = values[sj + j - fj];
        for i in fj..j {
            let g = values[sj + i - fj];
            let di = values[start[i] + i - first[i]];
            let l = g / di;
            d -= l * g;
            values[sj + i - fj] = l;
        }
        if !d.is_finite() || d.abs() <= tolerance * column_scale[j] {
            return Inertia::NearSingular;
        }
        if d < 0.0 {
            negative += 1;
        }
        values[sj + j - fj] = d;
    }
    Inertia::Counted { negative }
}

#[cfg(test)]
mod inertia_tests {
    use super::*;

    #[test]
    fn negative_pivots_count_the_eigenvalues_below_the_shift() {
        // diag(1, 2, 3) shifted by σ: negative eigenvalues are those below σ.
        let shifted = |sigma: f64| {
            let mut m = SymmetricTriplets::new(3);
            for (i, v) in [1.0, 2.0, 3.0].into_iter().enumerate() {
                m.add_upper(i, i, v - sigma);
            }
            // A coupling that keeps the eigenvalues of the tridiagonal
            // [[2, 1], [1, 2]] block: 1 and 3.
            m
        };
        let order = vec![0, 1, 2];
        let none = AtomicBool::new(false);
        assert_eq!(
            negative_pivots(&shifted(0.5), &order, 1e-13, &none),
            Inertia::Counted { negative: 0 }
        );
        assert_eq!(
            negative_pivots(&shifted(2.5), &order, 1e-13, &none),
            Inertia::Counted { negative: 2 }
        );
        assert_eq!(
            negative_pivots(&shifted(2.0), &order, 1e-13, &none),
            Inertia::NearSingular
        );
        // Coupled 2×2 [[2, 1], [1, 2]] − σI: eigenvalues 1 − σ and 3 − σ.
        let mut m = SymmetricTriplets::new(2);
        m.add_upper(0, 0, 2.0 - 2.0);
        m.add_upper(1, 1, 2.0 - 2.0);
        m.add_upper(0, 1, 1.0);
        // Zero leading pivot: reported, never guessed.
        assert_eq!(
            negative_pivots(&m, &[0, 1], 1e-13, &none),
            Inertia::NearSingular
        );
        let mut m = SymmetricTriplets::new(2);
        m.add_upper(0, 0, 2.0 - 1.5);
        m.add_upper(1, 1, 2.0 - 1.5);
        m.add_upper(0, 1, 1.0);
        assert_eq!(
            negative_pivots(&m, &[0, 1], 1e-13, &none),
            Inertia::Counted { negative: 1 }
        );
        assert_eq!(
            negative_pivots(&m, &[0, 1], 1e-13, &AtomicBool::new(true)),
            Inertia::Cancelled
        );
    }
}
