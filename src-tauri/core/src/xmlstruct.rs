//! XML → 语言结构：按元素形状归纳字段，生成 Go struct / TS interface / Rust struct。
//!
//! - 元素有属性或子元素 → 结构体；否则按文本内容推断标量（布尔 / 整数 / 浮点 / 字符串）。
//! - 同名兄弟元素 → 切片；同名元素跨兄弟归纳形状（属性与子元素取并集，保持源文顺序）。
//! - Go 走 `encoding/xml`：属性 `xml:"name,attr"`、文本 `xml:",chardata"`、根类型带 XMLName。
//! - TS / Rust 走本工具的 XML→JSON 映射：属性键 `@name`、元素自身文本键 `#text`。

use crate::error::{AppError, AppResult};
use crate::xml::{self, parse_document, Element, TEXT_KEY};
use heck::{ToSnakeCase, ToUpperCamelCase};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
enum Lang {
    Go,
    Ts,
    Rust,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bool,
    Int,
    Float,
    Str,
}

fn scalar_type(kind: Kind, lang: Lang) -> &'static str {
    match (lang, kind) {
        (Lang::Go, Kind::Bool) => "bool",
        (Lang::Go, Kind::Int) => "int64",
        (Lang::Go, Kind::Float) => "float64",
        (Lang::Go, Kind::Str) => "string",
        (Lang::Ts, Kind::Bool) => "boolean",
        (Lang::Ts, Kind::Int | Kind::Float) => "number",
        (Lang::Ts, Kind::Str) => "string",
        (Lang::Rust, Kind::Bool) => "bool",
        (Lang::Rust, Kind::Int) => "i64",
        (Lang::Rust, Kind::Float) => "f64",
        (Lang::Rust, Kind::Str) => "String",
    }
}

fn array_of(lang: Lang, t: &str) -> String {
    match lang {
        Lang::Go => format!("[]{t}"),
        Lang::Ts => format!("{t}[]"),
        Lang::Rust => format!("Vec<{t}>"),
    }
}

/// 带前导零的编号（工号、邮编、订单号）按字符串处理，避免推成数字丢掉零；`0.5` 除外。
fn leading_zero(v: &str) -> bool {
    let digits = v.strip_prefix('-').unwrap_or(v);
    digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.")
}

fn looks_int(v: &str) -> bool {
    !leading_zero(v) && v.parse::<i64>().is_ok()
}

fn looks_float(v: &str) -> bool {
    !leading_zero(v) && v.parse::<f64>().is_ok()
}

/// XML 无类型信息，只能按同一位置出现过的所有文本一起推断；全部命中才收窄。
fn infer(values: &[String]) -> Kind {
    if values.is_empty() {
        return Kind::Str;
    }
    if values.iter().all(|v| v == "true" || v == "false") {
        Kind::Bool
    } else if values.iter().all(|v| looks_int(v)) {
        Kind::Int
    } else if values.iter().all(|v| looks_float(v)) {
        Kind::Float
    } else {
        Kind::Str
    }
}

enum FieldKind {
    Attr,
    Child,
    Text,
}

struct Field {
    /// 源名：属性名或子元素名；文本字段不用。
    name: String,
    ty: String,
    kind: FieldKind,
}

/// 一组同名元素归纳出的形状：属性名并集、子元素名并集（均保持源文顺序）。
struct Shape {
    attrs: Vec<String>,
    /// (子元素名, 是否在同一父元素下重复出现)
    children: Vec<(String, bool)>,
}

fn shape_of(group: &[&Element]) -> Shape {
    let mut attrs: Vec<String> = Vec::new();
    let mut children: Vec<(String, bool)> = Vec::new();
    for e in group {
        for (k, _) in &e.attrs {
            if !attrs.iter().any(|a| a == k) {
                attrs.push(k.clone());
            }
        }
        let mut here: Vec<&str> = Vec::new();
        for c in e.child_elements() {
            let repeated = here.contains(&c.name.as_str());
            here.push(&c.name);
            match children.iter_mut().find(|(n, _)| n == &c.name) {
                Some((_, rep)) => *rep = *rep || repeated,
                None => children.push((c.name.clone(), repeated)),
            }
        }
    }
    Shape { attrs, children }
}

fn attr_values(group: &[&Element], key: &str) -> Vec<String> {
    group
        .iter()
        .filter_map(|e| e.attrs.iter().find(|(k, _)| k == key))
        .map(|(_, v)| xml::decode_entities(v))
        .filter(|v| !v.is_empty())
        .collect()
}

/// 归纳一组同名元素的类型；结构体定义推入 defs，返回类型引用。
/// `xml_name` 只在根类型上给出，用于 Go 的 XMLName 绑定。
fn type_of(
    group: &[&Element],
    name: &str,
    lang: Lang,
    xml_name: Option<&str>,
    defs: &mut Vec<String>,
    seen: &mut HashSet<String>,
) -> String {
    let shape = shape_of(group);
    let texts: Vec<String> = group
        .iter()
        .map(|e| e.text())
        .filter(|t| !t.is_empty())
        .collect();
    if shape.attrs.is_empty() && shape.children.is_empty() {
        return scalar_type(infer(&texts), lang).to_string();
    }
    let type_name = name.to_upper_camel_case();
    // 先占名再递归：同名元素嵌套时只产出一份定义，也避免递归结构无限展开。
    let fresh = seen.insert(type_name.clone());

    let mut fields: Vec<Field> = Vec::new();
    for a in &shape.attrs {
        fields.push(Field {
            ty: scalar_type(infer(&attr_values(group, a)), lang).to_string(),
            name: a.clone(),
            kind: FieldKind::Attr,
        });
    }
    for (cname, repeated) in &shape.children {
        let sub: Vec<&Element> = group
            .iter()
            .flat_map(|e| e.child_elements())
            .filter(|c| &c.name == cname)
            .collect();
        let ty = type_of(&sub, cname, lang, None, defs, seen);
        fields.push(Field {
            ty: if *repeated { array_of(lang, &ty) } else { ty },
            name: cname.clone(),
            kind: FieldKind::Child,
        });
    }
    if !texts.is_empty() {
        fields.push(Field {
            name: String::new(),
            ty: scalar_type(infer(&texts), lang).to_string(),
            kind: FieldKind::Text,
        });
    }
    if fresh {
        defs.push(render_struct(lang, &type_name, &fields, xml_name));
    }
    type_name
}

/// TS 键：不是合法标识符就加引号（`@id` / `#text` / 含连字符的元素名）。
fn ts_key(k: &str) -> String {
    let mut chars = k.chars();
    let ok = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ok {
        k.to_string()
    } else {
        format!("\"{k}\"")
    }
}

/// TS / Rust 侧的键名，与本工具的 XML→JSON 映射一致。
fn json_key(f: &Field) -> String {
    match f.kind {
        FieldKind::Attr => format!("@{}", f.name),
        FieldKind::Child => f.name.clone(),
        FieldKind::Text => TEXT_KEY.to_string(),
    }
}

fn render_struct(lang: Lang, name: &str, fields: &[Field], xml_name: Option<&str>) -> String {
    match lang {
        Lang::Go => {
            let mut s = format!("type {name} struct {{\n");
            if let Some(x) = xml_name {
                s.push_str(&format!("\tXMLName xml.Name `xml:\"{x}\"`\n"));
            }
            for f in fields {
                let (field, tag) = match f.kind {
                    FieldKind::Attr => (f.name.to_upper_camel_case(), format!("{},attr", f.name)),
                    FieldKind::Child => (f.name.to_upper_camel_case(), f.name.clone()),
                    FieldKind::Text => ("Text".to_string(), ",chardata".to_string()),
                };
                s.push_str(&format!("\t{field} {} `xml:\"{tag}\"`\n", f.ty));
            }
            s.push('}');
            s
        }
        Lang::Ts => {
            let mut s = format!("interface {name} {{\n");
            for f in fields {
                s.push_str(&format!("  {}: {};\n", ts_key(&json_key(f)), f.ty));
            }
            s.push('}');
            s
        }
        Lang::Rust => {
            let mut s = format!("#[derive(Debug, Serialize, Deserialize)]\npub struct {name} {{\n");
            for f in fields {
                let key = json_key(f);
                let field = match f.kind {
                    FieldKind::Text => "text".to_string(),
                    _ => f.name.to_snake_case(),
                };
                if field != key {
                    s.push_str(&format!("    #[serde(rename = \"{key}\")]\n"));
                }
                s.push_str(&format!("    pub {field}: {},\n", f.ty));
            }
            s.push('}');
            s
        }
    }
}

fn render_alias(lang: Lang, name: &str, ty: &str) -> String {
    match lang {
        Lang::Go => format!("type {name} {ty}"),
        Lang::Ts => format!("type {name} = {ty};"),
        Lang::Rust => format!("pub type {name} = {ty};"),
    }
}

pub fn xml_to_struct(input: String, lang: String, root_name: String) -> AppResult<String> {
    let doc = parse_document(&input)?;
    let root = doc.root();
    let lang = match lang.as_str() {
        "go" => Lang::Go,
        "ts" => Lang::Ts,
        "rust" => Lang::Rust,
        _ => return Err(AppError::Invalid("不支持的语言".to_string())),
    };
    // 未指定根类型名时跟随根元素名。
    let name = match root_name.trim() {
        "" => root.name.to_upper_camel_case(),
        r => r.to_upper_camel_case(),
    };

    let mut defs: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let top = type_of(&[root], &name, lang, Some(&root.name), &mut defs, &mut seen);
    if defs.is_empty() {
        // 根元素只有文本：没有结构可生成，给一个类型别名。
        defs.push(render_alias(lang, &name, &top));
    }
    defs.reverse(); // 根类型在前
    Ok(defs.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOKS: &str = r#"<catalog site="x"><book id="1" sku="A1"><title>A</title><price>9.9</price></book><book id="2" sku="B2"><title>B</title><price>20</price></book></catalog>"#;

    #[test]
    fn go_root_xmlname_attrs_and_slice() {
        let out = xml_to_struct(BOOKS.into(), "go".into(), String::new()).unwrap();
        assert!(out.starts_with("type Catalog struct"), "{out}");
        assert!(out.contains("XMLName xml.Name `xml:\"catalog\"`"), "{out}");
        assert!(out.contains("Site string `xml:\"site,attr\"`"), "{out}");
        assert!(out.contains("Book []Book `xml:\"book\"`"), "{out}");
        assert!(out.contains("type Book struct"), "{out}");
        assert!(out.contains("Id int64 `xml:\"id,attr\"`"), "{out}");
        assert!(out.contains("Sku string `xml:\"sku,attr\"`"), "{out}");
        assert!(out.contains("Title string `xml:\"title\"`"), "{out}");
        assert!(out.contains("Price float64 `xml:\"price\"`"), "{out}");
    }

    #[test]
    fn ts_quotes_attribute_keys() {
        let out = xml_to_struct(BOOKS.into(), "ts".into(), "Root".into()).unwrap();
        assert!(out.starts_with("interface Root"), "{out}");
        assert!(out.contains("\"@site\": string;"), "{out}");
        assert!(out.contains("book: Book[];"), "{out}");
        assert!(out.contains("title: string;"), "{out}");
    }

    #[test]
    fn rust_renames_attribute_and_text() {
        let out = xml_to_struct(
            r#"<note id="1">hello</note>"#.into(),
            "rust".into(),
            String::new(),
        )
        .unwrap();
        assert!(out.contains("pub struct Note"), "{out}");
        assert!(out.contains("#[serde(rename = \"@id\")]"), "{out}");
        assert!(out.contains("pub id: i64,"), "{out}");
        assert!(out.contains("#[serde(rename = \"#text\")]"), "{out}");
        assert!(out.contains("pub text: String,"), "{out}");
    }

    #[test]
    fn go_chardata_field() {
        let out = xml_to_struct(
            r#"<note id="1">hello</note>"#.into(),
            "go".into(),
            String::new(),
        )
        .unwrap();
        assert!(out.contains("Text string `xml:\",chardata\"`"), "{out}");
    }

    #[test]
    fn merges_shape_across_siblings() {
        // 第二个 item 多出 note 字段，归纳结果要覆盖并集
        let src = "<list><item><a>1</a></item><item><a>2</a><note>x</note></item></list>";
        let out = xml_to_struct(src.into(), "ts".into(), String::new()).unwrap();
        assert!(out.contains("a: number;"), "{out}");
        assert!(out.contains("note: string;"), "{out}");
    }

    #[test]
    fn leading_zero_stays_string() {
        let out =
            xml_to_struct("<a><code>007</code></a>".into(), "go".into(), String::new()).unwrap();
        assert!(out.contains("Code string"), "{out}");
    }

    #[test]
    fn text_only_root_becomes_alias() {
        let out = xml_to_struct("<a>true</a>".into(), "go".into(), String::new()).unwrap();
        assert_eq!(out, "type A bool");
    }

    #[test]
    fn invalid_xml_errors() {
        assert!(xml_to_struct("<a><b></a>".into(), "go".into(), String::new()).is_err());
        assert!(xml_to_struct("<a/>".into(), "xx".into(), String::new()).is_err());
    }
}
