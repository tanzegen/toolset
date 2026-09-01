<script lang="ts">
  import { api, errMsg } from "../ipc";
  import ToolPanel from "../components/ToolPanel.svelte";
  import SegmentedControl from "../components/SegmentedControl.svelte";
  import CopyButton from "../components/CopyButton.svelte";
  import { cls } from "../ui";
  import { persist } from "../persist.svelte";

  let dir = $state("x2j"); // x2j: XML→JSON；j2x: JSON→XML
  let indent = $state(2);
  // 两个方向各留一份输入，来回切换不会把上一份内容顶掉。
  let xmlInput = $state(
    '<catalog site="demo"><book id="1"><title>工具集</title><price>39.9</price></book><book id="2"><title>Toolset</title><price>19.9</price></book></catalog>',
  );
  let jsonInput = $state(
    '{"catalog":{"@site":"demo","book":[{"@id":"1","title":"工具集"},{"@id":"2","title":"Toolset"}]}}',
  );
  let output = $state("");
  let error = $state("");
  let seq = 0;

  persist("xmljson", {
    save: () => ({ dir, indent, xmlInput, jsonInput }),
    load: (s) => {
      dir = s.dir ?? dir;
      indent = s.indent ?? indent;
      xmlInput = s.xmlInput ?? xmlInput;
      jsonInput = s.jsonInput ?? jsonInput;
    },
  });

  const toJson = $derived(dir === "x2j");
  const input = $derived(toJson ? xmlInput : jsonInput);

  async function run() {
    const id = ++seq;
    error = "";
    if (!input.trim()) {
      output = "";
      return;
    }
    try {
      const r = toJson
        ? await api.xmlToJson(input, indent)
        : await api.jsonToXml(input, indent);
      if (id === seq) output = r;
    } catch (e) {
      if (id === seq) {
        error = errMsg(e);
        output = "";
      }
    }
  }

  $effect(() => {
    void [dir, indent, input];
    run();
  });
</script>

<ToolPanel
  wide
  title="XML ↔ JSON"
  description="按固定映射双向转换：属性 → @name，元素自身文本 → #text，同名兄弟元素 → 数组，值一律按字符串保留。"
>
  <div class="mb-3 flex flex-wrap items-center gap-3">
    <SegmentedControl
      bind:value={dir}
      options={[
        { label: "XML → JSON", value: "x2j" },
        { label: "JSON → XML", value: "j2x" },
      ]}
    />
    <SegmentedControl
      bind:value={indent}
      options={[
        { label: "2 空格", value: 2 },
        { label: "4 空格", value: 4 },
      ]}
    />
    {#if error}
      <span class="rounded-md bg-red-50 px-2 py-1 text-xs text-red-600 dark:bg-red-950/40 dark:text-red-400">
        {error}
      </span>
    {/if}
  </div>

  <div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
    <div>
      <div class="mb-1 flex h-7 items-center">
        <span class={cls.label}>{toJson ? "XML 输入" : "JSON 输入"}</span>
      </div>
      {#if toJson}
        <textarea
          bind:value={xmlInput}
          spellcheck="false"
          class="{cls.field} {cls.editorTall} resize-none font-mono leading-relaxed"
        ></textarea>
      {:else}
        <textarea
          bind:value={jsonInput}
          spellcheck="false"
          class="{cls.field} {cls.editorTall} resize-none font-mono leading-relaxed"
        ></textarea>
      {/if}
    </div>
    <div>
      <div class="mb-1 flex h-7 items-center justify-between">
        <span class={cls.label}>{toJson ? "JSON 输出" : "XML 输出"}</span>
        {#if output}<CopyButton text={output} />{/if}
      </div>
      <textarea
        value={output}
        readonly
        spellcheck="false"
        class="{cls.field} {cls.editorTall} resize-none bg-slate-50 font-mono leading-relaxed dark:bg-slate-900/60"
      ></textarea>
    </div>
  </div>
</ToolPanel>
