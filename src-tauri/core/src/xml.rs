//! XML 工具：解析（报错带行列）、美化（可配缩进）、压缩、字段提取（按元素路径投影）。
//!
//! 自带最小解析器，不引第三方 XML 依赖。覆盖：声明与处理指令、DOCTYPE、注释、CDATA、
//! 元素与属性、任意 UTF-8 文本。不做：DTD 实体展开、命名空间解析（前缀原样留在名字里）、
//! Schema 校验。
//!
//! 文本与属性值按**源文原样**保存（实体引用不展开），因此美化/压缩/字段提取对内容无损；
//! 需要真实值的场景（XML→JSON、结构推断）显式调用 [`decode_entities`]。

use crate::error::{AppError, AppResult};
use std::collections::BTreeMap;

/// 字段路径里表示「元素自身文本」的段名。
pub const TEXT_KEY: &str = "#text";
/// 字段路径里属性段的前缀。
pub const ATTR_PREFIX: char = '@';

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub name: String,
    /// 属性按源文顺序保存，值为原样文本。
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    /// 文本，原样保存（实体未展开）。
    Text(String),
    /// CDATA 段内容（不含 `<![CDATA[` 与 `]]>`）。
    CData(String),
    /// 注释内容（不含 `<!--` 与 `-->`）。
    Comment(String),
    /// 处理指令、XML 声明与 DOCTYPE，连同尖括号原样保存。
    Decl(String),
}

#[derive(Debug, Clone)]
pub struct Document {
    /// 顶层节点：声明、注释与唯一的根元素。
    pub nodes: Vec<Node>,
}

impl Document {
    pub fn root(&self) -> &Element {
        self.nodes
            .iter()
            .find_map(|n| match n {
                Node::Element(e) => Some(e),
                _ => None,
            })
            .expect("解析时已校验根元素存在")
    }
}

impl Element {
    pub fn new(name: impl Into<String>) -> Self {
        Element {
            name: name.into(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    /// 直接文本内容：Text 展开实体、CDATA 原样，拼接后去首尾空白。
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            match c {
                Node::Text(t) => s.push_str(&decode_entities(t)),
                Node::CData(t) => s.push_str(t),
                _ => {}
            }
        }
        s.trim().to_string()
    }

    /// 子元素，按源文顺序。
    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }
}

// —— 解析 ——

/// 名字字符：字母/数字（含非 ASCII）与 `_ - . :`，命名空间前缀原样留在名字里。
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')
}

fn line_col(src: &str, at: usize) -> (usize, usize) {
    let mut i = at.min(src.len());
    while i > 0 && !src.is_char_boundary(i) {
        i -= 1;
    }
    let upto = &src[..i];
    let line = upto.matches('\n').count() + 1;
    let col = upto.rsplit('\n').next().map_or(0, |s| s.chars().count()) + 1;
    (line, col)
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn err(&self, at: usize, msg: String) -> AppError {
        let (line, col) = line_col(self.src, at);
        AppError::Invalid(format!("第 {line} 行第 {col} 列: {msg}"))
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
    }

    /// 读到 `end` 为止，返回其间内容，游标停在 `end` 之后。
    fn take_until(&mut self, start: usize, end: &str, what: &str) -> AppResult<&'a str> {
        match self.rest().find(end) {
            Some(i) => {
                let inner = &self.rest()[..i];
                self.pos += i + end.len();
                Ok(inner)
            }
            None => Err(self.err(start, format!("{what}未闭合，缺少 {end}"))),
        }
    }

    fn parse_name(&mut self, at: usize, what: &str) -> AppResult<String> {
        let rest = self.rest();
        let len = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
        if len == 0 {
            return Err(self.err(at, format!("缺少{what}")));
        }
        self.pos += len;
        Ok(rest[..len].to_string())
    }

    /// `<!DOCTYPE …>` 等声明；内部子集 `[ … ]` 里的 `>` 不算结束。
    fn take_declaration(&mut self, start: usize) -> AppResult<&'a str> {
        let bytes = self.src.as_bytes();
        let mut i = self.pos + 2;
        let mut in_subset = false;
        while i < bytes.len() {
            match bytes[i] {
                b'[' => in_subset = true,
                b']' => in_subset = false,
                b'>' if !in_subset => {
                    let text = &self.src[self.pos..=i];
                    self.pos = i + 1;
                    return Ok(text);
                }
                _ => {}
            }
            i += 1;
        }
        Err(self.err(start, "声明未闭合，缺少 >".to_string()))
    }

    /// 解析节点序列。`parent` 为 None 表示顶层（读到 EOF 结束）；为 Some(名字) 表示元素
    /// 内容（读到对应结束标签前结束，结束标签由调用方消费）。
    fn parse_nodes(&mut self, parent: Option<&str>) -> AppResult<Vec<Node>> {
        let mut nodes = Vec::new();
        loop {
            if self.pos >= self.src.len() {
                return match parent {
                    Some(name) => Err(self.err(self.pos, format!("元素 <{name}> 未闭合"))),
                    None => Ok(nodes),
                };
            }
            let start = self.pos;
            let rest = self.rest();
            if rest.starts_with("</") {
                return match parent {
                    Some(_) => Ok(nodes),
                    None => Err(self.err(start, "多余的结束标签".to_string())),
                };
            }
            if rest.starts_with("<!--") {
                self.pos += 4;
                let inner = self.take_until(start, "-->", "注释")?;
                nodes.push(Node::Comment(inner.to_string()));
            } else if rest.starts_with("<![CDATA[") {
                self.pos += 9;
                let inner = self.take_until(start, "]]>", "CDATA 段")?;
                nodes.push(Node::CData(inner.to_string()));
            } else if rest.starts_with("<?") {
                self.pos += 2;
                let inner = self.take_until(start, "?>", "处理指令")?;
                nodes.push(Node::Decl(format!("<?{inner}?>")));
            } else if rest.starts_with("<!") {
                let text = self.take_declaration(start)?;
                nodes.push(Node::Decl(text.to_string()));
            } else if rest.starts_with('<') {
                nodes.push(Node::Element(self.parse_element()?));
            } else {
                let len = rest.find('<').unwrap_or(rest.len());
                self.pos += len;
                nodes.push(Node::Text(rest[..len].to_string()));
            }
        }
    }

    fn parse_element(&mut self) -> AppResult<Element> {
        let start = self.pos;
        self.pos += 1; // '<'
        let name = self.parse_name(start, "元素名")?;
        let mut attrs: Vec<(String, String)> = Vec::new();
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with("/>") {
                self.pos += 2;
                return Ok(Element {
                    name,
                    attrs,
                    children: Vec::new(),
                });
            }
            if rest.starts_with('>') {
                self.pos += 1;
                break;
            }
            if rest.is_empty() {
                return Err(self.err(start, format!("标签 <{name}> 未闭合")));
            }
            let at = self.pos;
            let key = self.parse_name(at, "属性名")?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(self.err(self.pos, format!("属性 {key} 缺少 =")));
            }
            self.pos += 1;
            self.skip_ws();
            let quote = match self.rest().chars().next() {
                Some(c @ ('"' | '\'')) => c,
                _ => return Err(self.err(self.pos, format!("属性 {key} 的值必须加引号"))),
            };
            self.pos += 1;
            let vstart = self.pos;
            let value = self.take_until(vstart, &quote.to_string(), "属性值")?;
            if attrs.iter().any(|(k, _)| k == &key) {
                return Err(self.err(at, format!("属性 {key} 重复")));
            }
            attrs.push((key, value.to_string()));
        }
        let children = self.parse_nodes(Some(&name))?;
        let close_at = self.pos;
        self.pos += 2; // '</'
        let close = self.parse_name(close_at, "结束标签名")?;
        self.skip_ws();
        if !self.rest().starts_with('>') {
            return Err(self.err(close_at, format!("结束标签 </{close}> 未闭合")));
        }
        self.pos += 1;
        if close != name {
            return Err(self.err(
                close_at,
                format!("结束标签 </{close}> 与开始标签 <{name}> 不匹配"),
            ));
        }
        Ok(Element {
            name,
            attrs,
            children,
        })
    }
}

/// 解析整篇文档，校验「有且只有一个根元素」。
pub fn parse_document(input: &str) -> AppResult<Document> {
    if input.trim().is_empty() {
        return Err(AppError::Empty);
    }
    let mut p = Parser { src: input, pos: 0 };
    let nodes = p.parse_nodes(None)?;
    let roots = nodes
        .iter()
        .filter(|n| matches!(n, Node::Element(_)))
        .count();
    if roots == 0 {
        return Err(AppError::Invalid("缺少根元素".to_string()));
    }
    if roots > 1 {
        return Err(AppError::Invalid("根元素只能有一个".to_string()));
    }
    if nodes
        .iter()
        .any(|n| matches!(n, Node::Text(t) if !t.trim().is_empty()))
    {
        return Err(AppError::Invalid("根元素之外不能有文本".to_string()));
    }
    Ok(Document { nodes })
}

// —— 实体 ——

fn char_ref(ent: &str) -> Option<char> {
    let num = ent.strip_prefix('#')?;
    let code = match num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => num.parse::<u32>().ok()?,
    };
    char::from_u32(code)
}

/// 展开内置实体与字符引用；无法识别的引用原样保留，不吞字符。
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // 实体名很短；限长避免把普通 & 之后的整段正文吞掉。
        let decoded = match rest.find(';').filter(|e| *e <= 12) {
            Some(end) => match &rest[1..end] {
                "lt" => Some(('<', end)),
                "gt" => Some(('>', end)),
                "amp" => Some(('&', end)),
                "quot" => Some(('"', end)),
                "apos" => Some(('\'', end)),
                other => char_ref(other).map(|c| (c, end)),
            },
            None => None,
        };
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 文本节点转义。
pub fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 属性值转义。
pub fn escape_attr(s: &str) -> String {
    escape_text(s).replace('"', "&quot;")
}

// —— 输出 ——

fn preserves_space(e: &Element) -> bool {
    e.attrs
        .iter()
        .any(|(k, v)| k == "xml:space" && v.trim() == "preserve")
}

fn open_tag(e: &Element) -> String {
    let mut s = String::from("<");
    s.push_str(&e.name);
    for (k, v) in &e.attrs {
        s.push(' ');
        s.push_str(k);
        s.push_str("=\"");
        // 源文可能用单引号包裹、值里含裸双引号；统一输出双引号，故此处补转义。
        s.push_str(&v.replace('"', "&quot;"));
        s.push('"');
    }
    s
}

fn close_tag(out: &mut String, name: &str) {
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

fn write_leaf(out: &mut String, n: &Node) {
    match n {
        Node::Text(t) => out.push_str(t),
        Node::CData(c) => {
            out.push_str("<![CDATA[");
            out.push_str(c);
            out.push_str("]]>");
        }
        Node::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
            out.push_str("-->");
        }
        Node::Decl(d) => out.push_str(d),
        Node::Element(_) => unreachable!("元素由 write_element / write_inline 处理"),
    }
}

/// 内联渲染：不换行、不缩进，文本空白原样保留。
fn write_inline(out: &mut String, n: &Node, preserve: bool) {
    match n {
        Node::Element(e) => {
            let preserve = preserve || preserves_space(e);
            out.push_str(&open_tag(e));
            if e.children.is_empty() {
                out.push_str("/>");
                return;
            }
            out.push('>');
            for c in &e.children {
                write_inline(out, c, preserve);
            }
            close_tag(out, &e.name);
        }
        _ => write_leaf(out, n),
    }
}

/// 逐行渲染节点序列（纯缩进用的空白文本丢弃）。
fn write_block(out: &mut String, nodes: &[Node], depth: usize, pad: &str, preserve: bool) {
    for n in nodes {
        if matches!(n, Node::Text(t) if t.trim().is_empty()) {
            continue;
        }
        out.push_str(&pad.repeat(depth));
        match n {
            Node::Element(e) => write_element(out, e, depth, pad, preserve),
            Node::Text(t) => out.push_str(t.trim()),
            _ => write_leaf(out, n),
        }
        out.push('\n');
    }
}

fn write_element(out: &mut String, e: &Element, depth: usize, pad: &str, preserve: bool) {
    let preserve = preserve || preserves_space(e);
    let significant: Vec<&Node> = e
        .children
        .iter()
        .filter(|n| !matches!(n, Node::Text(t) if t.trim().is_empty()))
        .collect();
    let open = open_tag(e);

    // 空元素统一收成自闭合。
    if significant.is_empty() && !preserve {
        out.push_str(&open);
        out.push_str("/>");
        return;
    }
    // 只有一段文本/CDATA：内联并去掉缩进空白，<t>\n  x\n</t> 收成 <t>x</t>。
    if !preserve && significant.len() == 1 {
        if let Node::Text(t) = significant[0] {
            out.push_str(&open);
            out.push('>');
            out.push_str(t.trim());
            close_tag(out, &e.name);
            return;
        }
        if matches!(significant[0], Node::CData(_)) {
            out.push_str(&open);
            out.push('>');
            write_leaf(out, significant[0]);
            close_tag(out, &e.name);
            return;
        }
    }
    // 混合内容或 xml:space="preserve"：原样内联，绝不改动有意义的空白。
    if preserve
        || significant
            .iter()
            .any(|n| matches!(n, Node::Text(_) | Node::CData(_)))
    {
        out.push_str(&open);
        out.push('>');
        for c in &e.children {
            write_inline(out, c, preserve);
        }
        close_tag(out, &e.name);
        return;
    }
    // 纯元素内容：子节点逐行缩进。
    out.push_str(&open);
    out.push_str(">\n");
    write_block(out, &e.children, depth + 1, pad, preserve);
    out.push_str(&pad.repeat(depth));
    close_tag(out, &e.name);
}

fn indent_pad(indent: u8) -> String {
    " ".repeat((indent as usize).clamp(1, 8))
}

/// 把元素渲染成缩进文本（字段提取与 JSON→XML 共用）。
pub fn render_element(e: &Element, indent: u8) -> String {
    let mut out = String::new();
    write_element(&mut out, e, 0, &indent_pad(indent), false);
    out
}

pub fn xml_format(input: String, indent: u8) -> AppResult<String> {
    let doc = parse_document(&input)?;
    let mut out = String::new();
    write_block(&mut out, &doc.nodes, 0, &indent_pad(indent), false);
    while out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

/// 压缩：只去掉元素间的缩进空白，注释与 CDATA 保留（无损）。
fn minify_nodes(out: &mut String, nodes: &[Node], preserve: bool) {
    // 同级出现非空白文本即视为混合内容，其中的空白有意义，一律原样保留。
    let mixed = preserve
        || nodes
            .iter()
            .any(|n| matches!(n, Node::Text(t) if !t.trim().is_empty()));
    for n in nodes {
        match n {
            Node::Text(_) => {
                if mixed {
                    write_leaf(out, n);
                }
            }
            Node::Element(e) => {
                let preserve = preserve || preserves_space(e);
                out.push_str(&open_tag(e));
                let empty = if preserve {
                    e.children.is_empty()
                } else {
                    e.children
                        .iter()
                        .all(|c| matches!(c, Node::Text(t) if t.trim().is_empty()))
                };
                if empty {
                    out.push_str("/>");
                } else {
                    out.push('>');
                    minify_nodes(out, &e.children, preserve);
                    close_tag(out, &e.name);
                }
            }
            _ => write_leaf(out, n),
        }
    }
}

pub fn xml_minify(input: String) -> AppResult<String> {
    let doc = parse_document(&input)?;
    let mut out = String::new();
    minify_nodes(&mut out, &doc.nodes, false);
    Ok(out)
}

// —— 字段提取（投影）——
// 路径是从根元素起的元素名链，同名兄弟元素等价于数组、路径不含下标；
// 属性写作 `@name`，元素自身文本写作 `#text`。

/// 字段路径前缀树。某节点 children 为空 = 选中的叶子，对应「整棵子树原样保留」。
#[derive(Default)]
struct PathTrie {
    children: BTreeMap<String, PathTrie>,
}

fn build_trie(paths: &[String]) -> PathTrie {
    let mut root = PathTrie::default();
    for p in paths {
        let mut node = &mut root;
        for seg in p.split('.').filter(|s| !s.is_empty()) {
            node = node.children.entry(seg.to_string()).or_default();
        }
    }
    root
}

/// 按 trie 投影：trie 到叶子即整棵子树保留；否则按源顺序挑中的属性、子元素与
/// （勾选 `#text` 时的）文本。注释与声明不进投影结果。
fn project(e: &Element, trie: &PathTrie) -> Element {
    if trie.children.is_empty() {
        return e.clone();
    }
    let keep_text = trie.children.contains_key(TEXT_KEY);
    Element {
        name: e.name.clone(),
        attrs: e
            .attrs
            .iter()
            .filter(|(k, _)| trie.children.contains_key(&format!("{ATTR_PREFIX}{k}")))
            .cloned()
            .collect(),
        children: e
            .children
            .iter()
            .filter_map(|n| match n {
                Node::Element(c) => trie
                    .children
                    .get(&c.name)
                    .map(|sub| Node::Element(project(c, sub))),
                Node::Text(_) | Node::CData(_) if keep_text => Some(n.clone()),
                _ => None,
            })
            .collect(),
    }
}

/// 按勾选的路径投影出新 XML（只输出根元素，不带声明与注释）。
pub fn xml_pick(input: String, paths: Vec<String>) -> AppResult<String> {
    let doc = parse_document(&input)?;
    let root = doc.root();
    let trie = build_trie(&paths);
    let projected = match trie.children.get(&root.name) {
        Some(sub) => project(root, sub),
        // 未勾选字段：给出同名空根元素，提示「请勾选」，而非误返回整篇。
        None => Element::new(root.name.clone()),
    };
    Ok(render_element(&projected, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_nested_indent_2() {
        let out = xml_format("<a><b><c>1</c></b></a>".into(), 2).unwrap();
        assert_eq!(out, "<a>\n  <b>\n    <c>1</c>\n  </b>\n</a>");
    }

    #[test]
    fn format_indent_4() {
        let out = xml_format("<a><b>1</b></a>".into(), 4).unwrap();
        assert_eq!(out, "<a>\n    <b>1</b>\n</a>");
    }

    #[test]
    fn format_trims_single_text_child() {
        let out = xml_format("<a>\n   hi  \n</a>".into(), 2).unwrap();
        assert_eq!(out, "<a>hi</a>");
    }

    #[test]
    fn format_normalizes_empty_element() {
        let out = xml_format("<a><b></b><c>  </c></a>".into(), 2).unwrap();
        assert_eq!(out, "<a>\n  <b/>\n  <c/>\n</a>");
    }

    #[test]
    fn format_keeps_mixed_content_verbatim() {
        let out = xml_format("<p>hello <b>bold</b> tail</p>".into(), 2).unwrap();
        assert_eq!(out, "<p>hello <b>bold</b> tail</p>");
    }

    #[test]
    fn format_keeps_prolog_comment_cdata() {
        let src = "<?xml version=\"1.0\"?><!--note--><a><![CDATA[x<y]]></a>";
        let out = xml_format(src.into(), 2).unwrap();
        assert_eq!(
            out,
            "<?xml version=\"1.0\"?>\n<!--note-->\n<a><![CDATA[x<y]]></a>"
        );
    }

    #[test]
    fn format_honors_xml_space_preserve() {
        let src = "<a><pre xml:space=\"preserve\">  x  </pre></a>";
        let out = xml_format(src.into(), 2).unwrap();
        assert_eq!(out, "<a>\n  <pre xml:space=\"preserve\">  x  </pre>\n</a>");
    }

    #[test]
    fn format_keeps_entities_raw() {
        let out = xml_format("<a>a &amp; b &unknown; c</a>".into(), 2).unwrap();
        assert_eq!(out, "<a>a &amp; b &unknown; c</a>");
    }

    #[test]
    fn format_requotes_single_quoted_attribute() {
        let out = xml_format("<a t='say \"hi\"'/>".into(), 2).unwrap();
        assert_eq!(out, "<a t=\"say &quot;hi&quot;\"/>");
    }

    #[test]
    fn minify_strips_indentation() {
        let src = "<a>\n  <b>1</b>\n  <c/>\n</a>";
        assert_eq!(xml_minify(src.into()).unwrap(), "<a><b>1</b><c/></a>");
    }

    #[test]
    fn minify_keeps_mixed_text() {
        let src = "<p>hello <b>x</b> tail</p>";
        assert_eq!(xml_minify(src.into()).unwrap(), src);
    }

    #[test]
    fn parse_error_reports_position() {
        let e = xml_format("<a>\n  <b></c>\n</a>".into(), 2).unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("第 2 行"), "{msg}");
        assert!(msg.contains("不匹配"), "{msg}");
    }

    #[test]
    fn parse_error_on_missing_root() {
        assert!(xml_format("<?xml version=\"1.0\"?>".into(), 2).is_err());
        assert!(xml_format("<a/><b/>".into(), 2).is_err());
        assert!(xml_format("   ".into(), 2).is_err());
    }

    #[test]
    fn parse_error_on_unclosed_element() {
        let msg = xml_format("<a><b></a>".into(), 2).unwrap_err().to_string();
        assert!(msg.contains("不匹配"), "{msg}");
    }

    #[test]
    fn decodes_entities_and_char_refs() {
        assert_eq!(
            decode_entities("a &lt;b&gt; &amp; &#65;&#x42;"),
            "a <b> & AB"
        );
        assert_eq!(decode_entities("50% &off; x"), "50% &off; x");
    }

    fn pick(input: &str, paths: &[&str]) -> String {
        xml_pick(input.into(), paths.iter().map(|s| s.to_string()).collect()).unwrap()
    }

    const BOOKS: &str = r#"<catalog site="x"><book id="1" lang="en"><title>A</title><price>10</price></book><book id="2" lang="zh"><title>B</title><price>20</price></book></catalog>"#;

    #[test]
    fn pick_child_element_across_siblings() {
        let out = pick(BOOKS, &["catalog.book.title"]);
        assert_eq!(
            out,
            "<catalog>\n  <book>\n    <title>A</title>\n  </book>\n  <book>\n    <title>B</title>\n  </book>\n</catalog>"
        );
    }

    #[test]
    fn pick_attribute_and_text() {
        let out = pick(BOOKS, &["catalog.book.@id", "catalog.book.title.#text"]);
        assert_eq!(
            out,
            "<catalog>\n  <book id=\"1\">\n    <title>A</title>\n  </book>\n  <book id=\"2\">\n    <title>B</title>\n  </book>\n</catalog>"
        );
    }

    #[test]
    fn pick_leaf_keeps_whole_subtree() {
        let out = pick(BOOKS, &["catalog.book"]);
        assert!(out.contains("lang=\"en\""));
        assert!(out.contains("<price>10</price>"));
        assert!(!out.contains("site=\"x\""));
    }

    #[test]
    fn pick_empty_selection_returns_empty_root() {
        assert_eq!(pick(BOOKS, &[]), "<catalog/>");
    }

    #[test]
    fn pick_preserves_source_order() {
        let out = pick(BOOKS, &["catalog.book.price", "catalog.book.title"]);
        let title = out.find("<title>").unwrap();
        let price = out.find("<price>").unwrap();
        assert!(title < price, "应跟随源文顺序：{out}");
    }
}
