use serde::{Deserialize, Serialize};
use specta::Type;

use super::pane::equal_ratios;
use super::{TabId, WorkspaceError};

pub const MAX_TAB_GROUP_SIZE: usize = 12;
pub const TAB_GROUP_COLORS: u8 = 8;
pub const MIN_ROW_RATIO: f64 = 0.10;
pub const MIN_COL_RATIO: f64 = 0.08;

pub type TabGroupId = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TabGroup {
    pub id: TabGroupId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    pub tab_ids: Vec<TabId>,
    #[serde(default)]
    pub collapsed: bool,
    pub row_ratios: Vec<f64>,
    pub col_ratios: Vec<Vec<f64>>,
}

/// Computes the balanced row sizes for a tab group of 1..=12 tabs.
pub fn row_counts(count: usize) -> Vec<usize> {
    match count {
        0 => Vec::new(),
        1 => vec![1],
        2 => vec![2],
        3 => vec![2, 1],
        4 => vec![2, 2],
        5 => vec![3, 2],
        6 => vec![3, 3],
        7 => vec![4, 3],
        8 => vec![4, 4],
        9 => vec![3, 3, 3],
        10 => vec![4, 3, 3],
        11 => vec![4, 4, 3],
        12 => vec![4, 4, 4],
        n => {
            let rows = n.div_ceil(4);
            let base = n / rows;
            let rem = n % rows;
            (0..rows)
                .map(|index| base + usize::from(index < rem))
                .collect()
        }
    }
}

fn normalize_vector(ratios: &[f64], count: usize, min_ratio: f64) -> Option<Vec<f64>> {
    if count == 0 {
        return ratios.is_empty().then(Vec::new);
    }
    if ratios.len() != count
        || ratios
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return None;
    }
    let sum: f64 = ratios.iter().sum();
    if !sum.is_finite() || sum <= 0.0 {
        return None;
    }
    let effective_min = min_ratio.min(1.0 / (count as f64));
    let mut normalized: Vec<f64> = ratios
        .iter()
        .map(|value| (value / sum).max(effective_min))
        .collect();
    let adjusted_sum: f64 = normalized.iter().sum();
    if !adjusted_sum.is_finite() || adjusted_sum <= 0.0 {
        return None;
    }
    for value in &mut normalized {
        *value /= adjusted_sum;
    }
    Some(normalized)
}

impl TabGroup {
    pub fn equal_layout(count: usize) -> (Vec<f64>, Vec<Vec<f64>>) {
        let counts = row_counts(count);
        let row_ratios = if counts.is_empty() {
            Vec::new()
        } else {
            equal_ratios(counts.len())
        };
        let col_ratios = counts.into_iter().map(equal_ratios).collect();
        (row_ratios, col_ratios)
    }

    pub fn new(id: TabGroupId, name: String, color: Option<u8>, tab_ids: Vec<TabId>) -> Self {
        let (row_ratios, col_ratios) = Self::equal_layout(tab_ids.len());
        Self {
            id,
            name,
            color,
            tab_ids,
            collapsed: false,
            row_ratios,
            col_ratios,
        }
    }

    pub fn reset_ratios(&mut self) {
        let (row_ratios, col_ratios) = Self::equal_layout(self.tab_ids.len());
        self.row_ratios = row_ratios;
        self.col_ratios = col_ratios;
    }

    pub fn normalize_ratios(&mut self) {
        let counts = row_counts(self.tab_ids.len());
        let Some(rows) = normalize_vector(&self.row_ratios, counts.len(), MIN_ROW_RATIO) else {
            self.reset_ratios();
            return;
        };
        if self.col_ratios.len() != counts.len() {
            self.reset_ratios();
            return;
        }
        let mut cols = Vec::with_capacity(counts.len());
        for (row, &count) in self.col_ratios.iter().zip(&counts) {
            let Some(normalized) = normalize_vector(row, count, MIN_COL_RATIO) else {
                self.reset_ratios();
                return;
            };
            cols.push(normalized);
        }
        self.row_ratios = rows;
        self.col_ratios = cols;
    }

    pub fn set_ratios(
        &mut self,
        row_ratios: &[f64],
        col_ratios: &[Vec<f64>],
    ) -> Result<(), WorkspaceError> {
        let counts = row_counts(self.tab_ids.len());
        let rows = normalize_vector(row_ratios, counts.len(), MIN_ROW_RATIO)
            .ok_or(WorkspaceError::InvalidValue)?;
        if col_ratios.len() != counts.len() {
            return Err(WorkspaceError::InvalidValue);
        }
        let mut cols = Vec::with_capacity(counts.len());
        for (row, &count) in col_ratios.iter().zip(&counts) {
            let normalized =
                normalize_vector(row, count, MIN_COL_RATIO).ok_or(WorkspaceError::InvalidValue)?;
            cols.push(normalized);
        }
        self.row_ratios = rows;
        self.col_ratios = cols;
        Ok(())
    }
}
