<script lang="ts">
  import { api, errMsg } from "../ipc";
  import ToolPanel from "../components/ToolPanel.svelte";
  import SegmentedControl from "../components/SegmentedControl.svelte";
  import CopyButton from "../components/CopyButton.svelte";
  import { cls } from "../ui";
  import { persist } from "../persist.svelte";

  let lang = $state("go");
  let rootName = $state("");
  let xml = $state(
    '<catalog site="demo"><book id="1" onSale="true"><title>工具集</title><price>39.9</price></book><book id="2" onSale="false"><title>Toolset</title><price>19.9</price></book></catalog>',
  );
  let output = $state("");
  let error = $state("");
  let seq = 0;

  persist("xmlstruct", {
    save: () => ({ lang, rootName, xml }),
    load: (s) => {
      lang = s.lang ?? lang;
      rootName = s.rootName ?? rootName;
      xml = s.xml ?? xml;
    },
  });

  async function run() {
    const id = ++seq;
    error = "";
    if (!xml.trim()) {
      output = "";
      return;
    }
    try {
      const r = await api.xmlToStruct(xml, lang, rootName);
      if (id === seq) output = r;
    } catch (e) {
      if (id === seq) {
        error = errMsg(e);
        output = "";
      }
    }
  }

  $effect(() => {
    void [xml, lang, rootName];
    run();
  });
</script>

<ToolPanel
  wide
  title="XML 转结构"
  description="按元素形状与文本推断类型，生成 Go struct（encoding/xml 标签）/ TypeScript interface / Rust struct（@属性、#text 键）。"
>
  <div class="mb-3 flex flex-wrap items-center gap-3">
    <SegmentedControl
      bind:value={lang}
      options={[
        { label: "Go", value: "go" },
        { label: "TypeScript", value: "ts" },
        { label: "Rust", value: "rust" },
      ]}
    />
    <div class="flex shrink-0 items-center gap-2">
      <span class="{cls.label} whitespace-nowrap">根类型名</span>
      <input bind:value={rootName} placeholder="默认取根元素名" class="{cls.field} w-44 font-mono" />
    </div>
  </div>

  {#if error}
    <p class="mb-3 rounded-lg bg-red-50 px-3 py-2 text-sm text-red-600 dark:bg-red-950/40 dark:text-red-400">
      {error}
    </p>
  {/if}

  <div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
    <div>
      <div class="mb-1 flex h-7 items-center"><span class={cls.label}>XML 输入</span></div>
      <textarea
        bind:value={xml}
        spellcheck="false"
        class="{cls.field} {cls.editorTall} resize-none font-mono leading-relaxed"
      ></textarea>
    </div>
    <div>
      <div class="mb-1 flex h-7 items-center justify-between">
        <span class={cls.label}>结构输出</span>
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
