//! .xlsx 预览：把各工作表渲染成 HTML 表格，支持多 sheet 标签切换。

use std::collections::{HashMap, HashSet};

use time::{Date, OffsetDateTime};

use crate::ooxml::{esc, Node, Package};

const MAX_ROWS: usize = 500;
const MAX_COLS: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellKind {
    General,
    Date,
    DateTime,
    Time,
    Percent,
}

struct SheetRef {
    name: String,
    part: String,
}

pub fn render(pkg: &mut Package, _rel: &str) -> Result<String, String> {
    let workbook = pkg.read_xml("xl/workbook.xml")?;
    let rels = pkg.read_rels("xl/workbook.xml");

    let mut sheets: Vec<SheetRef> = Vec::new();
    if let Some(sheets_node) = workbook.find("sheets") {
        for sheet in sheets_node.children_named("sheet") {
            let name = sheet.attr("name").unwrap_or("Sheet").to_string();
            let Some(rid) = sheet
                .attr_local("id")
                .or_else(|| sheet.attr_contains(":id"))
            else {
                continue;
            };
            let Some(rel) = rels.get(rid) else {
                continue;
            };
            if rel.external {
                continue;
            }
            let Some(part) = crate::ooxml::resolve_part("xl", &rel.target) else {
                continue;
            };
            sheets.push(SheetRef { name, part });
        }
    }
    if sheets.is_empty() {
        return Err("这个工作簿里没有工作表".to_string());
    }

    let shared = pkg
        .read_xml_opt("xl/sharedStrings.xml")
        .map(|root| parse_shared_strings(&root))
        .unwrap_or_default();
    let styles = pkg
        .read_xml_opt("xl/styles.xml")
        .map(|root| parse_cell_styles(&root))
        .unwrap_or_default();

    let mut tabs = String::new();
    let mut panels = String::new();
    for (i, sheet) in sheets.iter().enumerate() {
        let active = i == 0;
        tabs.push_str(&format!(
            r#"<button type="button" class="xl-tab{active}" data-sheet="{i}">{name}</button>"#,
            active = if active { " active" } else { "" },
            name = esc(&sheet.name),
        ));
        let table_html = match pkg.read_xml_opt(&sheet.part) {
            Some(sheet_xml) => render_sheet(&sheet_xml, pkg, _rel, &shared, &styles),
            None => r#"<div class="xl-empty muted">无法读取这个工作表</div>"#.to_string(),
        };
        panels.push_str(&format!(
            r#"<div class="xl-panel{active}" data-sheet="{i}">{table_html}</div>"#,
            active = if active { " active" } else { "" },
        ));
    }

    Ok(format!(
        r#"<div class="xl-app"><div class="xl-tabs" role="tablist">{tabs}</div>{panels}</div>"#
    ))
}

fn parse_shared_strings(root: &Node) -> Vec<String> {
    root.children_named("si").map(si_text).collect()
}

/// 读取 `<si>` / `<is>` 里的文本，跳过拼音注音 `<rPh>`。
fn si_text(node: &Node) -> String {
    let mut out = String::new();
    collect_text_skip(node, &mut out, true);
    out
}

fn collect_text_skip(node: &Node, out: &mut String, is_root: bool) {
    if !is_root && node.local() == "rPh" {
        return;
    }
    if node.local() == "t" {
        out.push_str(&node.text);
        return;
    }
    for c in &node.children {
        collect_text_skip(c, out, false);
    }
    if node.children.is_empty() {
        out.push_str(&node.text);
    }
}

fn parse_cell_styles(root: &Node) -> Vec<CellKind> {
    let mut custom: HashMap<String, String> = HashMap::new();
    if let Some(fmts) = root.child("numFmts") {
        for f in fmts.children_named("numFmt") {
            if let (Some(id), Some(code)) = (
                f.attr_local("numFmtId"),
                f.attr_local("formatCode"),
            ) {
                custom.insert(id.to_string(), code.to_string());
            }
        }
    }
    let mut kinds = Vec::new();
    if let Some(xfs) = root.child("cellXfs") {
        for xf in xfs.children_named("xf") {
            let id = xf.attr_local("numFmtId").unwrap_or("0");
            let kind = match id {
                "14" | "15" | "16" | "17" => CellKind::Date,
                "18" | "19" | "20" | "21" | "45" | "46" | "47" => CellKind::Time,
                "22" => CellKind::DateTime,
                "9" | "10" => CellKind::Percent,
                other => custom
                    .get(other)
                    .map(|code| classify_format(code))
                    .unwrap_or(CellKind::General),
            };
            kinds.push(kind);
        }
    }
    kinds
}

fn classify_format(code: &str) -> CellKind {
    // 去掉引号里的字面量和 [颜色] 之类的方括号段
    let mut cleaned = String::new();
    let mut in_quote = false;
    let mut in_bracket = false;
    for c in code.chars() {
        match c {
            '"' => in_quote = !in_quote,
            '[' if !in_quote => in_bracket = true,
            ']' if !in_quote => in_bracket = false,
            _ if !in_quote && !in_bracket => cleaned.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    if cleaned.contains('%') {
        return CellKind::Percent;
    }
    let has_date = cleaned.contains('y') || cleaned.contains('d');
    let has_time = cleaned.contains('h') || cleaned.contains('s');
    match (has_date, has_time) {
        (true, true) => CellKind::DateTime,
        (true, false) => CellKind::Date,
        (false, true) => CellKind::Time,
        (false, false) => CellKind::General,
    }
}

#[derive(Clone, Default)]
struct CellVal {
    text: String,
    formula: Option<String>,
}

fn render_sheet(
    sheet: &Node,
    _pkg: &mut Package,
    _rel: &str,
    shared: &[String],
    styles: &[CellKind],
) -> String {
    let mut cells: HashMap<(usize, usize), CellVal> = HashMap::new();
    let mut max_row = 0usize;
    let mut max_col = 0usize;

    if let Some(data) = sheet.child("sheetData") {
        let mut auto_row = 0usize;
        for row in data.children_named("row") {
            let row_idx = row
                .attr("r")
                .and_then(|v| v.parse::<usize>().ok())
                .map(|v| v.saturating_sub(1))
                .unwrap_or(auto_row);
            auto_row = row_idx + 1;
            let mut auto_col = 0usize;
            for c in row.children_named("c") {
                let (r, col) = match c.attr("r").and_then(parse_cell_ref) {
                    Some((r, col)) => (r, col),
                    None => (row_idx, auto_col),
                };
                auto_col = col + 1;
                let kind = c
                    .attr("s")
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|idx| styles.get(idx).copied())
                    .unwrap_or(CellKind::General);
                let ty = c.attr("t").unwrap_or("n");
                let raw_v = c.child("v").map(|v| v.text.clone()).unwrap_or_default();
                let formula = c.child("f").map(|f| f.text.clone()).filter(|f| !f.is_empty());

                let text = match ty {
                    "s" => raw_v
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| shared.get(i).cloned())
                        .unwrap_or_default(),
                    "inlineStr" => c.child("is").map(si_text).unwrap_or_default(),
                    "str" => raw_v.clone(),
                    "b" => {
                        if raw_v.trim() == "1" {
                            "TRUE".to_string()
                        } else {
                            "FALSE".to_string()
                        }
                    }
                    "e" => raw_v.clone(),
                    "d" => raw_v.clone(),
                    _ => format_number(&raw_v, kind),
                };

                // 公式没有缓存结果时（例如被某些工具刚保存过），退回显示公式本身
                let text = if text.is_empty() {
                    match &formula {
                        Some(f) => format!("={f}"),
                        None => text,
                    }
                } else {
                    text
                };

                if r < MAX_ROWS && col < MAX_COLS {
                    cells.insert((r, col), CellVal { text, formula });
                }
                max_row = max_row.max(r + 1);
                max_col = max_col.max(col + 1);
            }
        }
    }

    // 合并单元格：可能覆盖没有内容的空单元格，因此也会扩展表格范围
    let mut merges: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    let mut covered: HashSet<(usize, usize)> = HashSet::new();
    if let Some(mc) = sheet.child("mergeCells") {
        for m in mc.children_named("mergeCell") {
            let Some(reference) = m.attr("ref") else {
                continue;
            };
            let Some((a, b)) = reference.split_once(':') else {
                continue;
            };
            let (Some((r1, c1)), Some((r2, c2))) =
                (parse_cell_ref(a.trim()), parse_cell_ref(b.trim()))
            else {
                continue;
            };
            max_row = max_row.max(r2 + 1);
            max_col = max_col.max(c2 + 1);
            if r1 >= MAX_ROWS || c1 >= MAX_COLS {
                continue;
            }
            let r2 = r2.min(MAX_ROWS - 1);
            let c2 = c2.min(MAX_COLS - 1);
            if r2 < r1 || c2 < c1 {
                continue;
            }
            let rowspan = r2 - r1 + 1;
            let colspan = c2 - c1 + 1;
            if rowspan > 1 || colspan > 1 {
                merges.insert((r1, c1), (rowspan, colspan));
                for rr in r1..=r2 {
                    for cc in c1..=c2 {
                        if (rr, cc) != (r1, c1) {
                            covered.insert((rr, cc));
                        }
                    }
                }
            }
        }
    }

    let truncated = max_row > MAX_ROWS || max_col > MAX_COLS;
    let rows = max_row.min(MAX_ROWS);
    let cols = max_col.min(MAX_COLS);

    if rows == 0 || cols == 0 {
        return r#"<div class="xl-empty muted">空工作表</div>"#.to_string();
    }

    let mut html = String::from(r#"<div class="xl-scroll"><table class="xl-table"><tbody>"#);
    for r in 0..rows {
        html.push_str("<tr>");
        for c in 0..cols {
            if covered.contains(&(r, c)) {
                continue;
            }
            let mut attrs = String::new();
            if let Some(&(rowspan, colspan)) = merges.get(&(r, c)) {
                if rowspan > 1 {
                    attrs.push_str(&format!(r#" rowspan="{rowspan}""#));
                }
                if colspan > 1 {
                    attrs.push_str(&format!(r#" colspan="{colspan}""#));
                }
            }
            match cells.get(&(r, c)) {
                Some(cell) => {
                    let mut cls = String::new();
                    let mut title = String::new();
                    if let Some(f) = &cell.formula {
                        cls = r#" class="xl-formula""#.to_string();
                        title = format!(r#" title="={}""#, esc(f));
                    }
                    html.push_str(&format!(
                        "<td{attrs}{cls}{title}>{}</td>",
                        esc(&cell.text)
                    ));
                }
                None => html.push_str("<td></td>"),
            }
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div>");
    if truncated {
        html.push_str(&format!(
            r#"<div class="xl-note muted">内容较大，仅预览前 {MAX_ROWS} 行 × {MAX_COLS} 列</div>"#
        ));
    }
    html
}

fn parse_cell_ref(reference: &str) -> Option<(usize, usize)> {
    let s = reference.replace('$', "");
    let mut col = 0usize;
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        let ch = bytes[i].to_ascii_uppercase();
        col = col * 26 + (ch - b'A' + 1) as usize;
        i += 1;
    }
    if i == 0 || i == bytes.len() {
        return None;
    }
    let row: usize = s[i..].parse().ok()?;
    if col == 0 || row == 0 {
        return None;
    }
    Some((row - 1, col - 1))
}

fn format_number(raw: &str, kind: CellKind) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(value) = trimmed.parse::<f64>() else {
        return raw.to_string();
    };
    if !value.is_finite() {
        return raw.to_string();
    }
    match kind {
        CellKind::Date => format_excel_date(value, false, false),
        CellKind::DateTime => format_excel_date(value, true, false),
        CellKind::Time => format_excel_date(value, false, true),
        CellKind::Percent => {
            let pct = value * 100.0;
            format!("{}%", trim_float(pct, 2))
        }
        CellKind::General => trim_float(value, 10),
    }
}

fn trim_float(value: f64, frac_digits: usize) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let abs = value.abs();
    if abs >= 1e15 || abs < 1e-9 {
        return format!("{value:e}");
    }
    let mut s = format!("{value:.frac_digits$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

/// Excel 序列日期：1899-12-30 为 0（避开 1900 闰年 bug）。
fn format_excel_date(serial: f64, with_date: bool, time_only: bool) -> String {
    let total_secs = (serial * 86400.0).round() as i64;
    let days = total_secs.div_euclid(86400);
    let secs_of_day = total_secs.rem_euclid(86400);
    let hours = secs_of_day / 3600;
    let minutes = (secs_of_day % 3600) / 60;
    let seconds = secs_of_day % 60;

    let time = if seconds != 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours:02}:{minutes:02}")
    };
    if time_only {
        return time;
    }
    // Unix 纪元距 1899-12-30 的天数
    let unix_days = days - 25569;
    let date = OffsetDateTime::from_unix_timestamp(unix_days * 86400)
        .ok()
        .map(|dt| dt.date());
    let date_str = date.map(fmt_date).unwrap_or_else(|| "?".to_string());
    if with_date {
        format!("{date_str} {time}")
    } else {
        date_str
    }
}

fn fmt_date(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_ref_parsing() {
        assert_eq!(parse_cell_ref("A1"), Some((0, 0)));
        assert_eq!(parse_cell_ref("B3"), Some((2, 1)));
        assert_eq!(parse_cell_ref("$AA$10"), Some((9, 26)));
        assert_eq!(parse_cell_ref("bad"), None);
        assert_eq!(parse_cell_ref("1A"), None);
    }

    #[test]
    fn number_formatting() {
        assert_eq!(format_number("12", CellKind::General), "12");
        assert_eq!(format_number("0.30000000000000004", CellKind::General), "0.3");
        assert_eq!(format_number("0.25", CellKind::Percent), "25%");
        assert_eq!(
            format_number("46037", CellKind::Date),
            "2026-01-15"
        );
    }
}
