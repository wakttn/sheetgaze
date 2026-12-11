use std::collections::BTreeMap;

use formualizer::parse::parser::{ASTNode, ASTNodeType, Parser, ReferenceType};

use crate::domain::structure::{Axis, OriginMap, StructureOp, transform_axis_range};

#[derive(Clone, Debug, Default)]
pub struct FormulaContext {
    /// Current sheet name to the origin map for that sheet.
    pub transforms: BTreeMap<String, OriginMap>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewriteStatus {
    Unchanged,
    Rewritten(String),
    Unsupported(String),
}

pub struct FormulaRefEngine;

impl FormulaRefEngine {
    /// Rewrites formulas in `source_sheet` after a structural operation on
    /// `target_sheet`. Unqualified references are shifted only when the
    /// formula lives on the target sheet; qualified references are shifted
    /// when they point at the target sheet.
    ///
    /// References to deleted cells become `#REF!`, matching Excel. Ranges that
    /// are only partially deleted are shrunk instead.
    pub fn rewrite_for_op(
        expression: &str,
        source_sheet: &str,
        target_sheet: &str,
        op: StructureOp,
    ) -> RewriteStatus {
        rewrite(expression, |reference| {
            let apply = match &reference {
                ReferenceType::Cell { sheet, .. } | ReferenceType::Range { sheet, .. } => {
                    match sheet.as_deref() {
                        Some(name) => name == target_sheet,
                        None => source_sheet == target_sheet,
                    }
                }
                _ => false,
            };
            if !apply {
                return Ok(RefAction::Keep);
            }
            rewrite_reference_for_op(reference, op)
        })
    }

    /// Rewrites sheet-qualified references to structurally changed sheets at
    /// save time using the current-to-original origin map. References to
    /// deleted cells become `#REF!`.
    pub fn rewrite_for_origin(expression: &str, context: &FormulaContext) -> RewriteStatus {
        rewrite(expression, |reference| {
            let sheet = match &reference {
                ReferenceType::Cell { sheet, .. } | ReferenceType::Range { sheet, .. } => {
                    sheet.as_deref()
                }
                _ => return Ok(RefAction::Keep),
            };
            let Some(name) = sheet else {
                return Ok(RefAction::Keep);
            };
            let Some(origin) = context.transforms.get(name) else {
                return Ok(RefAction::Keep);
            };
            rewrite_reference_for_origin(reference, origin)
        })
    }

    /// Rewrites defined-name formulas. Only sheet-qualified references are
    /// changed; unqualified references are left untouched.
    pub fn rewrite_defined_name(expression: &str, context: &FormulaContext) -> RewriteStatus {
        Self::rewrite_for_origin(expression, context)
    }
}

/// What to do with a single reference discovered in a formula.
enum RefAction {
    Keep,
    Rewrite(ReferenceType),
    /// Replace the reference with Excel's `#REF!` error literal.
    RefError,
}

/// A possibly open one-dimensional range span.
type AxisSpan = (Option<u32>, Option<u32>);

fn rewrite<F>(expression: &str, mut mapper: F) -> RewriteStatus
where
    F: FnMut(ReferenceType) -> Result<RefAction, String>,
{
    let mut parser = match Parser::new(expression) {
        Ok(parser) => parser,
        Err(error) => return RewriteStatus::Unsupported(error.to_string()),
    };
    let ast = match parser.parse() {
        Ok(ast) => ast,
        Err(error) => return RewriteStatus::Unsupported(error.to_string()),
    };
    let mut references = Vec::new();
    collect_references(&ast, &mut references);
    let mut replacements = Vec::new();
    for (start, end, reference) in references {
        let action = match mapper(reference) {
            Ok(action) => action,
            Err(message) => return RewriteStatus::Unsupported(message),
        };
        if matches!(action, RefAction::Keep) {
            continue;
        }
        if start >= end || end > expression.len() {
            return RewriteStatus::Unsupported("reference span is outside the formula".to_string());
        }
        let replacement = match action {
            RefAction::Keep => unreachable!(),
            RefAction::Rewrite(updated) => updated.to_excel_string(),
            RefAction::RefError => ref_error_text(expression, start, end),
        };
        replacements.push((start, end, replacement));
    }
    if replacements.is_empty() {
        return RewriteStatus::Unchanged;
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut output = expression.to_string();
    for (start, end, text) in replacements.into_iter().rev() {
        output.replace_range(start..end, &text);
    }
    RewriteStatus::Rewritten(output)
}

/// Keeps a sheet qualifier on `#REF!`, matching Excel's
/// `Sheet1!#REF!` representation. Unqualified references become `#REF!`.
fn ref_error_text(expression: &str, start: usize, end: usize) -> String {
    let original = &expression[start..end];
    match original.rfind('!') {
        Some(position) => format!("{}!#REF!", &original[..position]),
        None => "#REF!".to_string(),
    }
}

fn collect_references(node: &ASTNode, out: &mut Vec<(usize, usize, ReferenceType)>) {
    match &node.node_type {
        ASTNodeType::Reference { reference, .. } => {
            if let Some(token) = &node.source_token {
                out.push((token.start, token.end, reference.clone()));
            }
        }
        ASTNodeType::UnaryOp { expr, .. } => collect_references(expr, out),
        ASTNodeType::BinaryOp { left, right, .. } => {
            collect_references(left, out);
            collect_references(right, out);
        }
        ASTNodeType::Function { args, .. } => {
            for argument in args {
                collect_references(argument, out);
            }
        }
        ASTNodeType::Call { callee, args } => {
            collect_references(callee, out);
            for argument in args {
                collect_references(argument, out);
            }
        }
        ASTNodeType::Array(rows) => {
            for row in rows {
                for item in row {
                    collect_references(item, out);
                }
            }
        }
        ASTNodeType::Literal(_) | ASTNodeType::Omitted => {}
    }
}

fn rewrite_reference_for_op(
    reference: ReferenceType,
    op: StructureOp,
) -> Result<RefAction, String> {
    match reference {
        ReferenceType::Cell {
            sheet,
            row,
            col,
            row_abs,
            col_abs,
        } => {
            let row0 = row.checked_sub(1).ok_or("invalid row")?;
            let col0 = col.checked_sub(1).ok_or("invalid column")?;
            let Some((row0, col0)) = transform_cell(row0, col0, op) else {
                return Ok(RefAction::RefError);
            };
            Ok(RefAction::Rewrite(ReferenceType::Cell {
                sheet,
                row: row0 + 1,
                col: col0 + 1,
                row_abs,
                col_abs,
            }))
        }
        ReferenceType::Range {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
            start_row_abs,
            start_col_abs,
            end_row_abs,
            end_col_abs,
        } => {
            let rows = transform_optional_axis(start_row, end_row, op.axis == Axis::Row, op)?;
            let cols = transform_optional_axis(start_col, end_col, op.axis == Axis::Column, op)?;
            let (Some((start_row, end_row)), Some((start_col, end_col))) = (rows, cols) else {
                return Ok(RefAction::RefError);
            };
            Ok(RefAction::Rewrite(ReferenceType::Range {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
                start_row_abs,
                start_col_abs,
                end_row_abs,
                end_col_abs,
            }))
        }
        ReferenceType::Cell3D { .. } | ReferenceType::Range3D { .. } => {
            Err("3D references cannot be shifted safely".to_string())
        }
        ReferenceType::External(_) | ReferenceType::Table(_) | ReferenceType::NamedRange(_) => {
            Ok(RefAction::Keep)
        }
    }
}

fn transform_cell(row: u32, col: u32, op: StructureOp) -> Option<(u32, u32)> {
    match op.axis {
        Axis::Row => transform_axis_range(row, row, op.mode, op.index, op.count)
            .map(|(start, _)| (start, col)),
        Axis::Column => transform_axis_range(col, col, op.mode, op.index, op.count)
            .map(|(start, _)| (row, start)),
    }
}

/// Returns `None` when the active axis of the range was deleted completely.
fn transform_optional_axis(
    start: Option<u32>,
    end: Option<u32>,
    active: bool,
    op: StructureOp,
) -> Result<Option<AxisSpan>, String> {
    match (start, end) {
        (Some(start), Some(end)) => {
            if !active {
                return Ok(Some((Some(start), Some(end))));
            }
            let start = start.checked_sub(1).ok_or("invalid range start")?;
            let end = end.checked_sub(1).ok_or("invalid range end")?;
            let Some((start, end)) = transform_axis_range(start, end, op.mode, op.index, op.count)
            else {
                return Ok(None);
            };
            Ok(Some((Some(start + 1), Some(end + 1))))
        }
        (None, None) => Ok(Some((None, None))),
        _ => Err("partially open ranges cannot be shifted safely".to_string()),
    }
}

fn rewrite_reference_for_origin(
    reference: ReferenceType,
    origin: &OriginMap,
) -> Result<RefAction, String> {
    match reference {
        ReferenceType::Cell {
            sheet,
            row,
            col,
            row_abs,
            col_abs,
        } => {
            let Some(row) = origin.current_row(row.checked_sub(1).ok_or("invalid row")?) else {
                return Ok(RefAction::RefError);
            };
            let Some(col) = origin.current_col(col.checked_sub(1).ok_or("invalid column")?) else {
                return Ok(RefAction::RefError);
            };
            Ok(RefAction::Rewrite(ReferenceType::Cell {
                sheet,
                row: row + 1,
                col: col + 1,
                row_abs,
                col_abs,
            }))
        }
        ReferenceType::Range {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
            start_row_abs,
            start_col_abs,
            end_row_abs,
            end_col_abs,
        } => {
            let rows = map_optional_origin(start_row, end_row, |start, end| {
                origin.transform_rows(start, end)
            })?;
            let cols = map_optional_origin(start_col, end_col, |start, end| {
                origin.transform_cols(start, end)
            })?;
            let (Some((start_row, end_row)), Some((start_col, end_col))) = (rows, cols) else {
                return Ok(RefAction::RefError);
            };
            Ok(RefAction::Rewrite(ReferenceType::Range {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
                start_row_abs,
                start_col_abs,
                end_row_abs,
                end_col_abs,
            }))
        }
        ReferenceType::Cell3D { .. } | ReferenceType::Range3D { .. } => {
            Err("3D references cannot be shifted safely".to_string())
        }
        ReferenceType::External(_) | ReferenceType::Table(_) | ReferenceType::NamedRange(_) => {
            Ok(RefAction::Keep)
        }
    }
}

/// Returns `None` when the active axis of the range was deleted completely.
fn map_optional_origin<F>(
    start: Option<u32>,
    end: Option<u32>,
    mut map: F,
) -> Result<Option<AxisSpan>, String>
where
    F: FnMut(u32, u32) -> Option<(u32, u32)>,
{
    match (start, end) {
        (Some(start), Some(end)) => {
            let start = start.checked_sub(1).ok_or("invalid range start")?;
            let end = end.checked_sub(1).ok_or("invalid range end")?;
            match map(start, end) {
                Some((start, end)) => Ok(Some((Some(start + 1), Some(end + 1)))),
                None => Ok(None),
            }
        }
        (None, None) => Ok(Some((None, None))),
        _ => Err("partially open ranges cannot be shifted safely".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::structure::{Axis, StructureMode, StructureOp};

    fn op(axis: Axis, mode: StructureMode, index: u32, count: u32) -> StructureOp {
        StructureOp {
            axis,
            mode,
            index,
            count,
        }
    }

    #[test]
    fn shifts_cells_and_ranges_after_row_insert() {
        let op = op(Axis::Row, StructureMode::Insert, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=A1+B2", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=A1+B3".to_string())
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=SUM(A1:A3)", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=SUM(A1:A4)".to_string())
        );
    }

    #[test]
    fn preserves_absolute_markers_and_sheet_names() {
        let op = op(Axis::Row, StructureMode::Insert, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("='Sheet2'!$A$2+$B$2", "Sheet1", "Sheet2", op),
            RewriteStatus::Rewritten("=Sheet2!$A$3+$B$2".to_string())
        );
    }

    #[test]
    fn leaves_unqualified_refs_on_other_sheets_unchanged() {
        let op = op(Axis::Row, StructureMode::Insert, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=A2+Sheet2!A2", "Sheet1", "Sheet2", op),
            RewriteStatus::Rewritten("=A2+Sheet2!A3".to_string())
        );
    }

    #[test]
    fn shifts_columns_and_whole_column_ranges() {
        let op = op(Axis::Column, StructureMode::Insert, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=B1+SUM(A:A)", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=C1+SUM(A:A)".to_string())
        );
    }

    #[test]
    fn replaces_deleted_cells_with_ref_error() {
        let op = op(Axis::Row, StructureMode::Delete, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=A2+B2", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=#REF!+#REF!".to_string())
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=SUM(A2:B2)", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=SUM(#REF!)".to_string())
        );
    }

    #[test]
    fn qualified_deleted_references_keep_sheet_qualifier() {
        let op = op(Axis::Row, StructureMode::Delete, 0, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=Sheet2!A1", "Sheet1", "Sheet2", op),
            RewriteStatus::Rewritten("=Sheet2!#REF!".to_string())
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("='My Sheet'!A1", "Sheet1", "My Sheet", op),
            RewriteStatus::Rewritten("='My Sheet'!#REF!".to_string())
        );
    }

    #[test]
    fn deleting_the_first_row_still_replaces_references() {
        let op = op(Axis::Row, StructureMode::Delete, 0, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=A1", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=#REF!".to_string())
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=SUM(A1:B1)", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=SUM(#REF!)".to_string())
        );
    }

    #[test]
    fn shrinks_partially_deleted_ranges() {
        let op = op(Axis::Row, StructureMode::Delete, 2, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=SUM(A1:A4)", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=SUM(A1:A3)".to_string())
        );
    }

    #[test]
    fn maps_original_coordinates_at_save_time() {
        let context = FormulaContext {
            transforms: BTreeMap::from([(
                "Sheet1".to_string(),
                OriginMap {
                    origin_rows: vec![Some(0), None, Some(1)],
                    origin_cols: vec![Some(0), Some(1)],
                },
            )]),
        };
        assert_eq!(
            FormulaRefEngine::rewrite_for_origin("=Sheet1!A2", &context),
            RewriteStatus::Rewritten("=Sheet1!A3".to_string())
        );
    }

    #[test]
    fn deleted_origin_coordinates_become_ref_error() {
        let context = FormulaContext {
            transforms: BTreeMap::from([(
                "Sheet1".to_string(),
                OriginMap {
                    origin_rows: vec![Some(1)],
                    origin_cols: vec![Some(0)],
                },
            )]),
        };
        assert_eq!(
            FormulaRefEngine::rewrite_for_origin("=Sheet1!A1", &context),
            RewriteStatus::Rewritten("=Sheet1!#REF!".to_string())
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_origin("=SUM(Sheet1!A1:A2)", &context),
            RewriteStatus::Rewritten("=SUM(Sheet1!A1:A1)".to_string())
        );
    }

    #[test]
    fn fully_deleted_origin_ranges_become_ref_error() {
        let context = FormulaContext {
            transforms: BTreeMap::from([(
                "Sheet1".to_string(),
                OriginMap {
                    origin_rows: vec![Some(2)],
                    origin_cols: vec![Some(0)],
                },
            )]),
        };
        assert_eq!(
            FormulaRefEngine::rewrite_for_origin("=SUM(Sheet1!A1:A2)", &context),
            RewriteStatus::Rewritten("=SUM(Sheet1!#REF!)".to_string())
        );
    }

    #[test]
    fn reparses_ref_error_literals_after_rewrite() {
        let op = op(Axis::Row, StructureMode::Insert, 1, 1);
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=#REF!*2", "Sheet1", "Sheet1", op),
            RewriteStatus::Unchanged
        );
        assert_eq!(
            FormulaRefEngine::rewrite_for_op("=#REF!+A2", "Sheet1", "Sheet1", op),
            RewriteStatus::Rewritten("=#REF!+A3".to_string())
        );
    }

    #[test]
    fn reports_parse_errors() {
        assert!(matches!(
            FormulaRefEngine::rewrite_for_op(
                "=SUM(",
                "S",
                "S",
                op(Axis::Row, StructureMode::Insert, 0, 1)
            ),
            RewriteStatus::Unsupported(_)
        ));
    }
}
