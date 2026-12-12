use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ui::view::ScreenView;

pub fn status_line(view: &ScreenView) -> String {
    let status = &view.status;
    let mut parts = vec![
        status.file_name.clone(),
        format!("[{}]", status.sheet_name),
        status.cell_label.clone(),
        status.mode_label.clone(),
    ];
    if status.dirty {
        parts.push("[+]".to_string());
    }
    if !status.fit_label.is_empty() {
        parts.push(status.fit_label.clone());
    }
    if status.selection_count > 1 {
        let kind = match status.selection_kind {
            Some(crate::domain::selection::SelectionMode::Row) => "line",
            Some(crate::domain::selection::SelectionMode::Column) => "col",
            Some(crate::domain::selection::SelectionMode::Block) => "block",
            _ => "sel",
        };
        parts.push(format!("{kind}:{}", status.selection_count));
    }
    if !status.formula_label.is_empty() {
        parts.push(status.formula_label.clone());
    }
    if !status.search_label.is_empty() {
        parts.push(status.search_label.clone());
    }
    if !status.filter_label.is_empty() {
        parts.push(status.filter_label.clone());
    }
    if !status.freeze_label.is_empty() {
        parts.push(status.freeze_label.clone());
    }
    if !status.load_label.is_empty() {
        parts.push(status.load_label.clone());
    }
    if !status.reload_label.is_empty() {
        parts.push(status.reload_label.clone());
    }
    if let Some(encoding) = &status.encoding_label {
        parts.push(format!("enc:{encoding}"));
    }
    if let Some(message) = &status.message {
        parts.push(message.clone());
    }
    parts.join("  ")
}

pub fn tabs_line(view: &ScreenView, width: u16) -> String {
    tabs_line_for(&view.tabs, view.active_sheet, width as usize)
}

/// Renders the sheet tabs so that the active tab stays visible. When all tabs
/// fit the line is unchanged; otherwise the window slides and `‹` / `›` mark
/// tabs hidden on either side.
fn tabs_line_for(tabs: &[String], active_sheet: usize, width: usize) -> String {
    if tabs.is_empty() || width == 0 {
        return String::new();
    }
    let active = active_sheet.min(tabs.len() - 1);
    let labels: Vec<String> = tabs
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if index == active {
                format!("[{name}]")
            } else {
                format!(" {name} ")
            }
        })
        .collect();
    let label_widths: Vec<usize> = labels
        .iter()
        .map(|label| UnicodeWidthStr::width(label.as_str()))
        .collect();
    let total = label_widths.iter().sum::<usize>() + tabs.len().saturating_sub(1);
    if total <= width {
        return labels.join(" ");
    }
    if label_widths[active] > width {
        return clip_to_width(&labels[active], width);
    }

    let mut start = active;
    let mut end = active + 1;
    let mut used = label_widths[active];
    while start > 0 {
        let extra = 1 + label_widths[start - 1];
        let left_indicator = if start - 1 > 0 { 2 } else { 0 };
        let right_indicator = if end < tabs.len() { 2 } else { 0 };
        if used + extra + left_indicator + right_indicator <= width {
            start -= 1;
            used += extra;
        } else {
            break;
        }
    }
    while end < tabs.len() {
        let extra = 1 + label_widths[end];
        let left_indicator = if start > 0 { 2 } else { 0 };
        let right_indicator = if end + 1 < tabs.len() { 2 } else { 0 };
        if used + extra + left_indicator + right_indicator <= width {
            end += 1;
            used += extra;
        } else {
            break;
        }
    }

    let mut show_left = start > 0;
    let mut show_right = end < tabs.len();
    let indicators = usize::from(show_left) * 2 + usize::from(show_right) * 2;
    if used + indicators > width {
        show_right = false;
        if used + usize::from(show_left) * 2 > width {
            show_left = false;
        }
    }

    let mut parts: Vec<&str> = Vec::new();
    if show_left {
        parts.push("‹");
    }
    parts.extend(labels[start..end].iter().map(String::as_str));
    if show_right {
        parts.push("›");
    }
    parts.join(" ")
}

/// Clips `text` to `width` display columns, appending `…` when truncated.
fn clip_to_width(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    let mut clipped = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let char_width = ch.width().unwrap_or(0);
        if used + char_width + 1 > width {
            break;
        }
        clipped.push(ch);
        used += char_width;
    }
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn assert_fits(rendered: &str, width: usize) {
        assert!(
            UnicodeWidthStr::width(rendered) <= width,
            "{rendered:?} should fit in {width} columns"
        );
    }

    #[test]
    fn keeps_all_tabs_when_they_fit() {
        let tabs = tabs(&["Alpha", "Beta", "Gamma"]);

        assert_eq!(tabs_line_for(&tabs, 1, 100), " Alpha  [Beta]  Gamma ");
    }

    #[test]
    fn scrolls_to_reveal_the_last_active_tab() {
        let names: Vec<String> = (0..10).map(|index| format!("S{index}")).collect();
        let rendered = tabs_line_for(&names, 9, 20);

        assert_eq!(rendered, "‹  S7   S8  [S9]");
        assert_fits(&rendered, 20);
    }

    #[test]
    fn marks_hidden_tabs_on_both_sides() {
        let names: Vec<String> = (0..10).map(|index| format!("A{index}")).collect();
        let rendered = tabs_line_for(&names, 5, 14);

        assert!(rendered.starts_with('‹'), "{rendered:?}");
        assert!(rendered.ends_with('›'), "{rendered:?}");
        assert!(rendered.contains("[A5]"), "{rendered:?}");
        assert_fits(&rendered, 14);
    }

    #[test]
    fn accounts_for_wide_characters() {
        let tabs = tabs(&["日本", "会計", "総務"]);
        let rendered = tabs_line_for(&tabs, 1, 13);

        assert!(rendered.contains("[会計]"), "{rendered:?}");
        assert_fits(&rendered, 13);
    }

    #[test]
    fn clips_an_active_tab_wider_than_the_line() {
        let tabs = tabs(&["VeryLongSheetName"]);
        let rendered = tabs_line_for(&tabs, 0, 5);

        assert_eq!(rendered, "[Ver…");
        assert_fits(&rendered, 5);
    }

    #[test]
    fn handles_empty_and_zero_width_inputs() {
        assert_eq!(tabs_line_for(&[], 0, 40), "");
        assert_eq!(tabs_line_for(&tabs(&["A"]), 0, 0), "");
        assert_eq!(tabs_line_for(&tabs(&["A", "B"]), 99, 5), "‹ [B]");
        assert_eq!(tabs_line_for(&tabs(&["A", "B"]), 99, 4), "[B]");
        assert_eq!(tabs_line_for(&tabs(&["A", "B"]), 0, 1), "…");
    }
}
