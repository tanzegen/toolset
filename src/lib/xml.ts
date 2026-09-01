// XML 前端模型：树视图与「字段提取」勾选 UI 由它驱动（与 JSON 侧前端解析同构）。
// 真正的变换（格式化 / 压缩 / 投影）走 Rust，这里只负责结构展示。
//
// 路径语义与后端 xml_pick 一致：从根元素起的元素名链，同名兄弟元素等价于数组、
// 路径不含下标；属性写作 @name，元素自身文本写作 #text。

import type { FieldNode } from "./fieldtree";

export type XmlElement = {
  kind: "element";
  name: string;
  attrs: [string, string][];
  children: XmlNode[];
};

export type XmlNode =
  | XmlElement
  | { kind: "text"; value: string }
  | { kind: "cdata"; value: string }
  | { kind: "comment"; value: string };

export type XmlParsed =
  | { ok: true; root: XmlElement }
  | { ok: false; msg: string };

const XHTML_NS = "http://www.w3.org/1999/xhtml";
export const TEXT_KEY = "#text";

/** 浏览器报错是英文的 "error on line X at column Y"，对齐后端的中文行列格式。 */
function parseErrorMessage(text: string): string {
  const m = /line (\d+) at column (\d+):\s*(.*)/i.exec(text);
  if (m) return `第 ${m[1]} 行第 ${m[2]} 列: ${m[3]}`;
  return text.split("\n").map((s) => s.trim()).find(Boolean) ?? "XML 解析失败";
}

function toNode(n: Node): XmlNode | null {
  switch (n.nodeType) {
    case Node.ELEMENT_NODE: {
      const el = n as Element;
      return {
        kind: "element",
        name: el.nodeName,
        attrs: Array.from(el.attributes).map((a) => [a.name, a.value] as [string, string]),
        children: Array.from(el.childNodes)
          .map((c) => toNode(c))
          .filter((c): c is XmlNode => c !== null),
      };
    }
    case Node.TEXT_NODE:
      return { kind: "text", value: (n as Text).data };
    case Node.CDATA_SECTION_NODE:
      return { kind: "cdata", value: (n as CDATASection).data };
    case Node.COMMENT_NODE:
      return { kind: "comment", value: (n as Comment).data };
    default:
      return null; // 处理指令等不进树
  }
}

export function parseXml(src: string): XmlParsed {
  const doc = new DOMParser().parseFromString(src, "application/xml");
  const err =
    doc.getElementsByTagNameNS(XHTML_NS, "parsererror")[0] ??
    (doc.documentElement?.nodeName === "parsererror" ? doc.documentElement : undefined);
  if (err) return { ok: false, msg: parseErrorMessage(err.textContent ?? "") };
  const root = doc.documentElement;
  if (!root) return { ok: false, msg: "缺少根元素" };
  return { ok: true, root: toNode(root) as XmlElement };
}

// —— 字段树 ——

function clip(v: string): string {
  const s = v.trim();
  return s.length > 24 ? s.slice(0, 24) + "…" : s;
}

export function childElements(e: XmlElement): XmlElement[] {
  return e.children.filter((c): c is XmlElement => c.kind === "element");
}

/** 元素的直接文本（含 CDATA），去首尾空白。 */
export function directText(e: XmlElement): string {
  return e.children
    .map((c) => (c.kind === "text" || c.kind === "cdata" ? c.value : ""))
    .join("")
    .trim();
}

function firstSample(values: string[]): string {
  return clip(values.find((v) => v.trim() !== "") ?? "");
}

/** 对一组同名元素（跨兄弟并集）构建下一层可勾选节点。 */
function buildChildren(group: XmlElement[], parent: string): FieldNode[] {
  const out: FieldNode[] = [];

  const attrNames: string[] = [];
  for (const e of group) for (const [k] of e.attrs) if (!attrNames.includes(k)) attrNames.push(k);
  for (const k of attrNames) {
    const values = group.flatMap((e) => e.attrs.filter(([n]) => n === k).map(([, v]) => v));
    out.push({
      key: `@${k}`,
      path: `${parent}.@${k}`,
      type: "属性",
      sample: firstSample(values),
      children: [],
    });
  }

  const names: string[] = [];
  const repeated = new Set<string>();
  for (const e of group) {
    const here = new Set<string>();
    for (const c of childElements(e)) {
      if (!names.includes(c.name)) names.push(c.name);
      if (here.has(c.name)) repeated.add(c.name);
      here.add(c.name);
    }
  }
  for (const name of names) {
    const sub = group.flatMap((e) => childElements(e).filter((c) => c.name === name));
    out.push(nodeFor(name, sub, `${parent}.${name}`, repeated.has(name)));
  }

  // 元素自身的文本：只有当同级还有属性或子元素时才需要单独勾选；
  // 否则该元素本身就是叶子，勾选它即连文本一起保留。
  if ((attrNames.length || names.length) && group.some((e) => directText(e) !== "")) {
    out.push({
      key: TEXT_KEY,
      path: `${parent}.${TEXT_KEY}`,
      type: "文本",
      sample: firstSample(group.map(directText)),
      children: [],
    });
  }
  return out;
}

function nodeFor(name: string, group: XmlElement[], path: string, repeated: boolean): FieldNode {
  const children = buildChildren(group, path);
  return {
    key: name,
    path,
    type: children.length ? (repeated ? "元素[]" : "元素") : repeated ? "文本[]" : "文本",
    sample: children.length ? "" : firstSample(group.map(directText)),
    children,
  };
}

/** 从根元素推断字段树（顶层节点即根元素本身）。 */
export function buildXmlFieldTree(root: XmlElement): FieldNode[] {
  return [nodeFor(root.name, [root], root.name, false)];
}
