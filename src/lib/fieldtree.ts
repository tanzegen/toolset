// 字段勾选树的共享模型：JSON 与 XML 的「字段提取」共用同一套节点结构与勾选组件。
// 路径语义由各自的构建器决定（见 jsonfields.ts / xml.ts），此处只定义结构。

export type FieldNode = {
  key: string; // 本级键名（XML 侧属性为 @name、元素自身文本为 #text）
  path: string; // 完整点路径
  type: string; // 展示用类型标签
  sample: string; // 叶子节点的首个示例值（非叶为空）
  children: FieldNode[]; // 空 = 叶子
};

/** 节点下所有叶子路径（用于三态勾选与全选）。 */
export function leafPaths(n: FieldNode): string[] {
  return n.children.length ? n.children.flatMap(leafPaths) : [n.path];
}
