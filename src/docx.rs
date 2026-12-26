//! .docx 预览：把 document.xml 渲染成语义化 HTML。

use std::cell::RefCell;
use std::collections::HashMap;

use crate::ooxml::{esc, media_url, resolve_part, Node, Package, Rels};

#[derive(Default)]
struct Styles {
    /// styleId -> 标题级别（1-6，0 表示 Title）
    headings: HashMap<String, u8>,
    /// styleId -> 样式定义的编号 (numId, ilvl)
    numbering: HashMap<String, (String, u8)>,
}

struct Ctx<'a> {
    doc_rel: &'a str,
    rels: &'a Rels,
    styles: Styles,
    /// numId -> ilvl -> numFmt
    numbering: HashMap<String, HashMap<String, String>>,
    /// 有序列表计数器 (numId, ilvl) -> 当前序号
    counters: RefCell<HashMap<(String, u8), usize>>,
}

pub fn render(pkg: &mut Package, rel: &str) -> Result<String, String> {
    let document = pkg.read_xml("word/document.xml")?;
    let rels = pkg.read_rels("word/document.xml");
    let styles = pkg
        .read_xml_opt("word/styles.xml")
        .map(|n| parse_styles(&n))
        .unwrap_or_default();
    let numbering = pkg
        .read_xml_opt("word/numbering.xml")
        .map(|n| parse_numbering(&n))
        .unwrap_or_default();

    let body = document
        .child("body")
        .ok_or_else(|| "文档缺少正文内容".to_string())?;
    let ctx = Ctx {
        doc_rel: rel,
        rels: &rels,
        styles,
        numbering,
        counters: RefCell::new(HashMap::new()),
    };
    let html = ctx.render_blocks(body);
    if html.trim().is_empty() {
        return Ok(r#"<div class="docx-empty muted">这个文档没有可显示的内容</div>"#.to_string());
    }
    Ok(format!(r#"<article class="docx-body">{html}</article>"#))
}

impl<'a> Ctx<'a> {
    fn render_blocks(&self, parent: &Node) -> String {
        let mut out = String::new();
        for child in &parent.children {
            match child.local() {
                "p" => out.push_str(&self.render_paragraph(child)),
                "tbl" => out.push_str(&self.render_table(child)),
                "sdt" => {
                    if let Some(content) = child.child("sdtContent") {
                        out.push_str(&self.render_blocks(content));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn render_paragraph(&self, p: &Node) -> String {
        let ppr = p.child("pPr");
        let style_id = ppr
            .and_then(|x| x.child("pStyle"))
            .and_then(|x| x.attr_local("val"));
        let heading = style_id.and_then(|s| self.styles.headings.get(s).copied());
        let align = ppr
            .and_then(|x| x.child("jc"))
            .and_then(|x| x.attr_local("val"))
            .map(|v| match v {
                "center" => "text-align:center",
                "right" => "text-align:right",
                "both" => "text-align:justify",
                "left" => "text-align:left",
                _ => "",
            })
            .unwrap_or("");

        let inner = self.render_inlines(p);

        // 列表项：优先段落自身的 numPr，其次样式里定义的 numPr
        let num_pr = ppr
            .and_then(|x| x.child("numPr"))
            .and_then(parse_numpr)
            .or_else(|| style_id.and_then(|s| self.styles.numbering.get(s).cloned()));
        if let Some((num_id, ilvl)) = num_pr {
            let fmt = self
                .numbering
                .get(&num_id)
                .and_then(|m| m.get(&ilvl.to_string()))
                .map(String::as_str)
                .unwrap_or("bullet");
            let marker = if fmt == "bullet" || fmt == "none" || fmt.is_empty() {
                "•".to_string()
            } else {
                let mut counters = self.counters.borrow_mut();
                let entry = counters.entry((num_id.clone(), ilvl)).or_insert(0);
                *entry += 1;
                if fmt == "decimal" {
                    format!("{}.", *entry)
                } else {
                    "•".to_string()
                }
            };
            let indent = 0.5 + ilvl as f64 * 1.4;
            return format!(
                r#"<div class="docx-li" style="margin-left:{indent:.2}em"><span class="docx-li-mark">{marker}</span>{inner}</div>"#,
                inner = if inner.trim().is_empty() {
                    "&nbsp;".to_string()
                } else {
                    inner
                }
            );
        }

        if inner.trim().is_empty() {
            return r#"<p class="docx-p docx-empty-p"></p>"#.to_string();
        }

        let style_attr = if align.is_empty() {
            String::new()
        } else {
            format!(r#" style="{align}""#)
        };

        match heading {
            Some(0) => format!(r#"<h1 class="docx-title"{style_attr}>{inner}</h1>"#),
            Some(level @ 1..=6) => {
                format!(r#"<h{level} class="docx-h"{style_attr}>{inner}</h{level}>"#)
            }
            _ => format!(r#"<p class="docx-p"{style_attr}>{inner}</p>"#),
        }
    }

    fn render_inlines(&self, node: &Node) -> String {
        let mut out = String::new();
        for child in &node.children {
            match child.local() {
                "r" => out.push_str(&self.render_run(child)),
                "hyperlink" => {
                    let inner = self.render_inlines(child);
                    let rid = child
                        .attr_local("id")
                        .or_else(|| child.attr_contains(":id"));
                    let href = rid
                        .and_then(|id| self.rels.get(id))
                        .filter(|r| r.external)
                        .map(|r| r.target.clone());
                    if let Some(href) = href {
                        out.push_str(&format!(
                            r#"<a href="{}" target="_blank" rel="noopener noreferrer">{inner}</a>"#,
                            esc(&href)
                        ));
                    } else if let Some(anchor) = child.attr_local("anchor") {
                        out.push_str(&format!(
                            r##"<a href="#{}">{inner}</a>"##,
                            esc(anchor)
                        ));
                    } else {
                        out.push_str(&inner);
                    }
                }
                "ins" | "sdtContent" | "fldSimple" | "smartTag" | "sdt" => {
                    if child.local() == "sdt" {
                        if let Some(content) = child.child("sdtContent") {
                            out.push_str(&self.render_inlines(content));
                        }
                    } else {
                        out.push_str(&self.render_inlines(child));
                    }
                }
                "del" => {}
                _ => {}
            }
        }
        out
    }

    fn render_run(&self, r: &Node) -> String {
        let rpr = r.child("rPr");
        let mut css = String::new();
        let mut bold = false;
        let mut italic = false;
        let mut underline = false;
        let mut strike = false;

        if let Some(rpr) = rpr {
            if let Some(b) = rpr.child("b") {
                bold = !is_off(b);
            }
            if let Some(i) = rpr.child("i") {
                italic = !is_off(i);
            }
            if let Some(u) = rpr.child("u") {
                underline = u.attr_local("val") != Some("none");
            }
            if let Some(s) = rpr.child("strike") {
                strike = !is_off(s);
            }
            if let Some(sz) = rpr.child("sz").and_then(|x| x.attr_local("val")) {
                if let Ok(half) = sz.parse::<f64>() {
                    let px = half / 2.0 * 96.0 / 72.0;
                    css.push_str(&format!("font-size:{px:.1}px;"));
                }
            }
            if let Some(color) = rpr.child("color").and_then(|x| x.attr_local("val")) {
                let c = color.trim_start_matches('#');
                if c.len() == 6 && c.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    css.push_str(&format!("color:#{c};"));
                }
            }
            if let Some(hl) = rpr.child("highlight").and_then(|x| x.attr_local("val")) {
                if let Some(color) = highlight_color(hl) {
                    css.push_str(&format!("background:{color};"));
                }
            }
            if let Some(va) = rpr.child("vertAlign").and_then(|x| x.attr_local("val")) {
                match va {
                    "superscript" => css.push_str("vertical-align:super;font-size:0.75em;"),
                    "subscript" => css.push_str("vertical-align:sub;font-size:0.75em;"),
                    _ => {}
                }
            }
        }

        let mut inner = String::new();
        for child in &r.children {
            match child.local() {
                "t" => inner.push_str(&esc(&child.text)),
                "tab" => inner.push_str("&emsp;"),
                "br" | "cr" => inner.push_str("<br>"),
                "noBreakHyphen" => inner.push('-'),
                "drawing" | "pict" => inner.push_str(&self.render_drawing(child)),
                "ruby" => {
                    if let Some(base) = child.child("rubyBase") {
                        inner.push_str(&esc(&base.text_all()));
                    }
                }
                _ => {}
            }
        }

        if inner.is_empty() {
            return inner;
        }

        if bold {
            inner = format!("<strong>{inner}</strong>");
        }
        if italic {
            inner = format!("<em>{inner}</em>");
        }
        if underline {
            inner = format!("<u>{inner}</u>");
        }
        if strike {
            inner = format!("<s>{inner}</s>");
        }
        if css.is_empty() {
            inner
        } else {
            format!(r#"<span style="{css}">{inner}</span>"#)
        }
    }

    fn render_drawing(&self, drawing: &Node) -> String {
        let Some(blip) = drawing.find("blip") else {
            return String::new();
        };
        let rid = blip
            .attr_local("embed")
            .or_else(|| blip.attr_contains(":embed"));
        let Some(rel) = rid.and_then(|id| self.rels.get(id)) else {
            return String::new();
        };
        if rel.external {
            return String::new();
        }
        let Some(entry) = resolve_part("word", &rel.target) else {
            return String::new();
        };
        let url = media_url(self.doc_rel, &entry);
        let mut style = String::new();
        if let Some(extent) = drawing.find("extent") {
            if let Some(cx) = extent.attr("cx").and_then(|v| v.parse::<f64>().ok()) {
                let w = cx / 9525.0;
                style = format!(r#" style="width:{w:.0}px;max-width:100%;height:auto""#);
            }
        }
        let alt = drawing
            .find("docPr")
            .and_then(|n| n.attr("descr").or_else(|| n.attr("name")))
            .unwrap_or("");
        format!(
            r#"<img class="docx-img" src="{url}" alt="{alt}"{style} loading="lazy">"#,
            alt = esc(alt)
        )
    }

    fn render_table(&self, tbl: &Node) -> String {
        struct CellOut {
            colspan: usize,
            rowspan: usize,
            html: String,
        }
        let mut rows: Vec<Vec<CellOut>> = Vec::new();
        // 列 -> 覆盖该列的 rowspan 起始单元格 (行号, 行内下标)
        let mut active: HashMap<usize, (usize, usize)> = HashMap::new();

        for (row_idx, tr) in tbl.children_named("tr").enumerate() {
            rows.push(Vec::new());
            let mut col = 0usize;
            for tc in tr.children_named("tc") {
                while active.contains_key(&col) {
                    col += 1;
                }
                let tcpr = tc.child("tcPr");
                let colspan = tcpr
                    .and_then(|x| x.child("gridSpan"))
                    .and_then(|x| x.attr_local("val"))
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                let vmerge = tcpr.and_then(|x| x.child("vMerge"));
                let is_continue = vmerge
                    .map(|vm| vm.attr_local("val").map(|v| v != "restart").unwrap_or(true))
                    .unwrap_or(false);

                if is_continue {
                    if let Some(&(owner_row, owner_cell)) = active.get(&col) {
                        if let Some(cell) = rows
                            .get_mut(owner_row)
                            .and_then(|r| r.get_mut(owner_cell))
                        {
                            cell.rowspan += 1;
                        }
                        for c in col..col + colspan {
                            active.insert(c, (owner_row, owner_cell));
                        }
                    }
                    col += colspan;
                    continue;
                }

                let html = self.render_blocks(tc);
                let cell_idx = rows[row_idx].len();
                rows[row_idx].push(CellOut {
                    colspan,
                    rowspan: 1,
                    html,
                });
                if vmerge.is_some() {
                    for c in col..col + colspan {
                        active.insert(c, (row_idx, cell_idx));
                    }
                }
                col += colspan;
            }
        }

        let mut out = String::from(r#"<div class="docx-table-wrap"><table class="docx-table">"#);
        for row in &rows {
            out.push_str("<tr>");
            for cell in row {
                out.push_str("<td");
                if cell.colspan > 1 {
                    out.push_str(&format!(r#" colspan="{}""#, cell.colspan));
                }
                if cell.rowspan > 1 {
                    out.push_str(&format!(r#" rowspan="{}""#, cell.rowspan));
                }
                out.push('>');
                out.push_str(&cell.html);
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</table></div>");
        out
    }
}

fn is_off(node: &Node) -> bool {
    matches!(node.attr_local("val"), Some("0" | "false" | "off"))
}

fn highlight_color(val: &str) -> Option<&'static str> {
    Some(match val {
        "yellow" => "#fff3a3",
        "green" => "#c9f7c9",
        "cyan" => "#c5f3f3",
        "magenta" => "#f7c9f7",
        "blue" => "#c9d9f7",
        "red" => "#f7c9c9",
        "darkYellow" => "#e8d27a",
        "lightGray" => "#eeeeee",
        _ => return None,
    })
}

fn parse_numpr(numpr: &Node) -> Option<(String, u8)> {
    let num_id = numpr
        .child("numId")
        .and_then(|x| x.attr_local("val"))
        .unwrap_or("0")
        .to_string();
    if num_id == "0" {
        return None;
    }
    let ilvl: u8 = numpr
        .child("ilvl")
        .and_then(|x| x.attr_local("val"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Some((num_id, ilvl))
}

fn parse_styles(root: &Node) -> Styles {
    let mut styles = Styles::default();
    let mut based_on: HashMap<String, String> = HashMap::new();

    for style in root.children_named("style") {
        let Some(id) = style.attr_local("styleId") else {
            continue;
        };
        let name = style
            .child("name")
            .and_then(|n| n.attr_local("val"))
            .unwrap_or("");
        let lower = name.to_ascii_lowercase();
        let level = if lower == "title" {
            Some(0)
        } else if let Some(rest) = lower.strip_prefix("heading ") {
            rest.trim().parse::<u8>().ok().filter(|l| (1..=6).contains(l))
        } else if let Some(rest) = id.to_ascii_lowercase().strip_prefix("heading") {
            rest.trim().parse::<u8>().ok().filter(|l| (1..=6).contains(l))
        } else {
            None
        };
        if let Some(level) = level {
            styles.headings.insert(id.to_string(), level);
        }
        if let Some(numpr) = style
            .child("pPr")
            .and_then(|p| p.child("numPr"))
            .and_then(parse_numpr)
        {
            styles.numbering.insert(id.to_string(), numpr);
        }
        if let Some(parent) = style.child("basedOn").and_then(|n| n.attr_local("val")) {
            based_on.insert(id.to_string(), parent.to_string());
        }
    }

    // 基于其它样式的自定义样式继承标题级别和编号
    for (id, parent) in &based_on {
        let mut cur = parent.as_str();
        for _ in 0..8 {
            if !styles.numbering.contains_key(id) {
                if let Some(numpr) = styles.numbering.get(cur).cloned() {
                    styles.numbering.insert(id.clone(), numpr);
                }
            }
            if styles.headings.contains_key(id) {
                break;
            }
            if let Some(level) = styles.headings.get(cur).copied() {
                styles.headings.insert(id.clone(), level);
                break;
            }
            match based_on.get(cur) {
                Some(next) => cur = next.as_str(),
                None => break,
            }
        }
    }
    styles
}

fn parse_numbering(root: &Node) -> HashMap<String, HashMap<String, String>> {
    let mut abstracts: HashMap<String, HashMap<String, String>> = HashMap::new();
    for abs in root.children_named("abstractNum") {
        let Some(id) = abs.attr_local("abstractNumId") else {
            continue;
        };
        let mut levels = HashMap::new();
        for lvl in abs.children_named("lvl") {
            let ilvl = lvl.attr_local("ilvl").unwrap_or("0").to_string();
            let fmt = lvl
                .child("numFmt")
                .and_then(|n| n.attr_local("val"))
                .unwrap_or("bullet")
                .to_string();
            levels.insert(ilvl, fmt);
        }
        abstracts.insert(id.to_string(), levels);
    }

    let mut nums = HashMap::new();
    for num in root.children_named("num") {
        let Some(id) = num.attr_local("numId") else {
            continue;
        };
        let Some(abs_id) = num
            .child("abstractNumId")
            .and_then(|n| n.attr_local("val"))
        else {
            continue;
        };
        if let Some(levels) = abstracts.get(abs_id) {
            nums.insert(id.to_string(), levels.clone());
        }
    }
    nums
}
