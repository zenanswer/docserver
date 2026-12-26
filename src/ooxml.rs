//! OOXML（docx/xlsx/pptx）共用的 zip 读取、XML DOM 与关系表工具。

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use quick_xml::events::{BytesRef, Event};
use quick_xml::reader::Reader;
use quick_xml::XmlVersion;
use zip::ZipArchive;

use crate::ui;

/// 单个 Office 文档的大小上限。
pub const MAX_DOC_SIZE: u64 = 100 * 1024 * 1024;
/// 单个 zip 条目解压后的上限。
pub const MAX_ENTRY_SIZE: u64 = 32 * 1024 * 1024;
/// 一次预览所有条目解压后的总预算。
pub const MAX_TOTAL_SIZE: u64 = 200 * 1024 * 1024;

/// 打开一个 OOXML zip 包，按需读取 XML 和媒体条目。
pub struct Package {
    archive: ZipArchive<File>,
    budget: u64,
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("无法读取文件：{e}"))?;
        if meta.len() > MAX_DOC_SIZE {
            return Err(format!(
                "文件过大（{} MB），无法在线预览",
                meta.len() / 1024 / 1024
            ));
        }
        let file = File::open(path).map_err(|e| format!("无法打开文件：{e}"))?;
        let archive = ZipArchive::new(file)
            .map_err(|_| "无法解析该 Office 文档（可能已加密或文件损坏）".to_string())?;
        Ok(Self {
            archive,
            budget: MAX_TOTAL_SIZE,
        })
    }

    fn read_limited(&mut self, name: &str, limit: u64) -> Option<Vec<u8>> {
        let mut entry = self.archive.by_name(name).ok()?;
        let size = entry.size();
        if size > limit || size > self.budget {
            return None;
        }
        let mut buf = Vec::with_capacity(size as usize);
        entry.read_to_end(&mut buf).ok()?;
        self.budget = self.budget.saturating_sub(buf.len() as u64);
        Some(buf)
    }

    pub fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        self.read_limited(name, MAX_ENTRY_SIZE)
    }

    pub fn read_str(&mut self, name: &str) -> Option<String> {
        self.read(name)
            .map(|b| String::from_utf8_lossy(&b).to_string())
    }

    pub fn read_xml(&mut self, name: &str) -> Result<Node, String> {
        let text = self
            .read_str(name)
            .ok_or_else(|| format!("文档缺少必要部件：{name}"))?;
        parse_xml(&text)
    }

    pub fn read_xml_opt(&mut self, name: &str) -> Option<Node> {
        let text = self.read_str(name)?;
        parse_xml(&text).ok()
    }

    pub fn read_rels(&mut self, part: &str) -> Rels {
        let rels_part = rels_part_for(part);
        match self.read_str(&rels_part) {
            Some(text) => parse_rels(&text),
            None => Rels::default(),
        }
    }

    /// 读取内嵌媒体（图片等），预算是独立的调用方新建的 Package。
    pub fn media(&mut self, name: &str) -> Option<Vec<u8>> {
        self.read(name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn local(&self) -> &str {
        local_name(&self.name)
    }

    /// 按精确属性名查找。
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// 按属性本地名查找（忽略前缀），例如 `val` 匹配 `w:val`。
    pub fn attr_local(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| local_name(k) == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn attr_contains(&self, suffix: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.ends_with(suffix))
            .map(|(_, v)| v.as_str())
    }

    /// 第一个本地名匹配的直接子元素。
    pub fn child(&self, local: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.local() == local)
    }

    pub fn children_named<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.local() == local)
    }

    /// 深度优先查找第一个本地名匹配的后代。
    pub fn find(&self, local: &str) -> Option<&Node> {
        for c in &self.children {
            if c.local() == local {
                return Some(c);
            }
            if let Some(found) = c.find(local) {
                return Some(found);
            }
        }
        None
    }

    /// 拼接自身与所有后代的文本。
    pub fn text_all(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        if self.children.is_empty() {
            out.push_str(&self.text);
            return;
        }
        out.push_str(&self.text);
        for c in &self.children {
            c.collect_text(out);
        }
    }
}

pub fn local_name(name: &str) -> &str {
    match name.rfind(':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// 把 XML 文本解析成简单的 DOM 树。
pub fn parse_xml(xml: &str) -> Result<Node, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<Node> = vec![Node {
        name: "#root".to_string(),
        ..Default::default()
    }];

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(make_node(&e)?);
            }
            Ok(Event::Empty(e)) => {
                let node = make_node(&e)?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Ok(Event::End(_)) => {
                if stack.len() > 1 {
                    let node = stack.pop().unwrap();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    }
                }
            }
            Ok(Event::Text(t)) => {
                let s = t.xml_content(XmlVersion::Implicit1_0);
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&s);
                }
            }
            Ok(Event::CData(c)) => {
                let s = c.into_inner();
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                let s = resolve_ref(&r);
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&s);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(format!("XML 解析失败：{e}")),
        }
    }

    let root = stack.into_iter().next().unwrap_or_default();
    root.children
        .into_iter()
        .next()
        .ok_or_else(|| "XML 内容为空".to_string())
}

fn make_node(e: &quick_xml::events::BytesStart<'_>) -> Result<Node, String> {
    let name = e.name().as_ref().to_string();
    let mut attrs = Vec::new();
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref().to_string();
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map(|v| v.to_string())
            .unwrap_or_else(|_| attr.value.to_string());
        attrs.push((key, value));
    }
    Ok(Node {
        name,
        attrs,
        children: Vec::new(),
        text: String::new(),
    })
}

fn resolve_ref(r: &BytesRef<'_>) -> String {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        return c.to_string();
    }
    match &**r {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        other => format!("&{other};"),
    }
}

#[derive(Debug, Clone)]
pub struct Rel {
    pub target: String,
    pub external: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Rels {
    map: HashMap<String, Rel>,
}

impl Rels {
    pub fn get(&self, id: &str) -> Option<&Rel> {
        self.map.get(id)
    }
}

pub fn parse_rels(xml: &str) -> Rels {
    let mut rels = Rels::default();
    let Ok(root) = parse_xml(xml) else {
        return rels;
    };
    for rel in root.children_named("Relationship") {
        let (Some(id), Some(target)) = (rel.attr("Id"), rel.attr("Target")) else {
            continue;
        };
        let external = rel
            .attr("TargetMode")
            .map(|m| m.eq_ignore_ascii_case("External"))
            .unwrap_or(false);
        rels.map.insert(
            id.to_string(),
            Rel {
                target: target.to_string(),
                external,
            },
        );
    }
    rels
}

pub fn dir_of_part(part: &str) -> &str {
    match part.rfind('/') {
        Some(i) => &part[..i],
        None => "",
    }
}

pub fn file_name_of_part(part: &str) -> &str {
    match part.rfind('/') {
        Some(i) => &part[i + 1..],
        None => part,
    }
}

/// `ppt/slides/slide1.xml` -> `ppt/slides/_rels/slide1.xml.rels`
pub fn rels_part_for(part: &str) -> String {
    format!("{}/_rels/{}.rels", dir_of_part(part), file_name_of_part(part))
}

/// 把关系里的 Target 解析成 zip 内绝对路径（相对 base_dir）。
pub fn resolve_part(base_dir: &str, target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    let raw: Vec<&str> = if let Some(stripped) = target.strip_prefix('/') {
        stripped.split('/').collect()
    } else {
        let mut v: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
        v.extend(target.split('/'));
        v
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// 为预览页生成内嵌图片的 URL。
pub fn media_url(doc_rel: &str, entry: &str) -> String {
    format!(
        "/__officemedia?doc={}&entry={}",
        ui::enc_query(doc_rel),
        ui::enc_query(entry)
    )
}

/// 转义 HTML，供渲染器复用。
pub fn esc(s: &str) -> String {
    ui::esc(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_parts_stays_inside() {
        assert_eq!(
            resolve_part("ppt/slides", "../media/image1.png").as_deref(),
            Some("ppt/media/image1.png")
        );
        assert_eq!(
            resolve_part("ppt/slides", "/ppt/media/image1.png").as_deref(),
            Some("ppt/media/image1.png")
        );
        assert_eq!(resolve_part("word", "../../etc/passwd"), None);
        assert_eq!(resolve_part("", "word/document.xml").as_deref(), Some("word/document.xml"));
    }

    #[test]
    fn parse_xml_handles_entities_and_text() {
        let root = parse_xml(
            r#"<a x="1 &amp; 2"><b>Hello &amp; &lt;x&gt; &#20013;</b><c/></a>"#,
        )
        .unwrap();
        assert_eq!(root.attr("x"), Some("1 & 2"));
        let b = root.child("b").unwrap();
        assert_eq!(b.text, "Hello & <x> 中");
        assert!(root.child("c").is_some());
    }

    #[test]
    fn rels_part_for_nested() {
        assert_eq!(
            rels_part_for("ppt/slides/slide1.xml"),
            "ppt/slides/_rels/slide1.xml.rels"
        );
    }
}
