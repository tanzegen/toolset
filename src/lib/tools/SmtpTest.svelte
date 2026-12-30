<script lang="ts">
  import ToolPanel from "../components/ToolPanel.svelte";
  import SegmentedControl from "../components/SegmentedControl.svelte";
  import Icon from "../components/Icon.svelte";
  import CopyButton from "../components/CopyButton.svelte";
  import { cls } from "../ui";
  import { errMsg } from "../ipc";
  import { persist } from "../persist.svelte";
  import { net, type SmtpLogLine, type SmtpReport, type SmtpSecurity, type SmtpStep } from "../net";

  const SECURITY_OPTIONS = [
    { label: "SSL/TLS", value: "ssl" },
    { label: "STARTTLS", value: "starttls" },
    { label: "不加密", value: "none" },
  ];
  const DEFAULT_PORT: Record<SmtpSecurity, number> = { ssl: 465, starttls: 587, none: 25 };

  const STEP_LABEL: Record<SmtpStep["step"], string> = {
    connect: "连接服务器",
    starttls: "STARTTLS 加密",
    auth: "登录认证",
    send: "发送邮件",
  };
  const TLS_HINT =
    "核对加密方式与端口是否匹配：465 通常用 SSL/TLS，587 通常用 STARTTLS，选反会握手失败或超时。证书错误时检查服务器地址是否与证书域名一致。";
  const FAILURE_HINT: Record<SmtpStep["step"], string> = {
    connect: `核对服务器地址与端口，以及本机网络或防火墙是否放行。${TLS_HINT}`,
    starttls: TLS_HINT,
    auth: "QQ、163、Gmail 等邮箱须填授权码或应用专用密码，而不是网页登录密码，并需先在邮箱设置中开启 SMTP 服务。",
    send: "发件人通常须与登录账号一致；也可能是收件地址不存在，或服务器不允许向该地址发信。",
  };

  let host = $state("");
  let port = $state(DEFAULT_PORT.ssl);
  let security = $state<SmtpSecurity>("ssl");
  let skipTlsVerify = $state(false);
  let username = $state("");
  let password = $state("");
  let from = $state("");
  let to = $state("");

  let running = $state(false);
  let report = $state<SmtpReport | null>(null);
  let testedServer = $state(""); // 本次结果对应的服务器，表单随后可能被改动
  let err = $state("");

  // 密码不参与持久化，避免明文落盘。
  persist("smtp-test", {
    save: () => ({ host, port, security, skipTlsVerify, username, from, to }),
    load: (s) => {
      host = s.host ?? host;
      port = s.port ?? port;
      security = s.security ?? security;
      skipTlsVerify = s.skipTlsVerify ?? skipTlsVerify;
      username = s.username ?? username;
      from = s.from ?? from;
      to = s.to ?? to;
    },
  });

  const canVerify = $derived(!running && host.trim() !== "" && port >= 1 && port <= 65535);
  const canSend = $derived(canVerify && to.trim() !== "");
  const mailAccepted = $derived(report?.steps.some((s) => s.step === "send" && s.ok) ?? false);
  const logText = $derived(report?.log.map(formatLogLine).join("\n") ?? "");
  const diagnosticText = $derived(
    [`服务器：${testedServer}`, ...(report?.steps.map(formatStep) ?? []), "", "协议通讯日志（C 客户端 / S 服务器）：", logText].join("\n"),
  );

  function formatStep(s: SmtpStep): string {
    return `${s.ok ? "✓" : "✗"} ${STEP_LABEL[s.step]}（${s.timeMs} ms）：${s.detail}`;
  }

  function formatLogLine(line: SmtpLogLine): string {
    const seconds = (line.atMs / 1000).toFixed(3);
    return `[${seconds}] ${line.direction === "client" ? "C" : "S"}: ${line.text}`;
  }

  function changeSecurity(next: SmtpSecurity) {
    security = next;
    port = DEFAULT_PORT[next];
  }

  async function run(recipient: string | null) {
    running = true;
    report = null;
    err = "";
    testedServer = `${host.trim()}:${port}（${SECURITY_OPTIONS.find((o) => o.value === security)?.label}）`;
    try {
      report = await net.smtpTest({ host, port, security, username, password, from, to: recipient, skipTlsVerify });
    } catch (e) {
      err = errMsg(e);
    } finally {
      running = false;
    }
  }
</script>

<ToolPanel
  title="SMTP 发件测试"
  description="⚠ 需联网：逐步验证发件服务器的连接、加密与登录，并可发送一封测试邮件，定位配置错在哪一项。"
>
  <div class="{cls.card} space-y-4 px-4 py-4">
    <div class="flex flex-wrap items-center gap-3">
      <SegmentedControl
        options={SECURITY_OPTIONS}
        bind:value={() => security, (v) => changeSecurity(v as SmtpSecurity)}
      />
      {#if security === "none"}
        <span class="text-xs text-amber-600 dark:text-amber-400">账号密码将以明文传输</span>
      {:else}
        <label class="flex items-center gap-2 text-xs text-red-600 dark:text-red-400">
          <input type="checkbox" class="accent-red-600" bind:checked={skipTlsVerify} />
          ⚠ 跳过 TLS 证书校验（仅内网自签用）
        </label>
      {/if}
    </div>

    <div class="grid grid-cols-[1fr_8rem] gap-3">
      <label class="space-y-1">
        <span class={cls.label}>SMTP 服务器</span>
        <input bind:value={host} placeholder="如 smtp.example.com" spellcheck="false" class="{cls.field} font-mono" />
      </label>
      <label class="space-y-1">
        <span class={cls.label}>端口</span>
        <input bind:value={port} type="number" min="1" max="65535" class="{cls.field} font-mono" />
      </label>
    </div>

    <div class="grid grid-cols-2 gap-3">
      <label class="space-y-1">
        <span class={cls.label}>账号</span>
        <input bind:value={username} placeholder="留空则不登录" spellcheck="false" class="{cls.field} font-mono" />
      </label>
      <label class="space-y-1">
        <span class={cls.label}>密码 / 授权码（不保存）</span>
        <input bind:value={password} type="password" autocomplete="off" class="{cls.field} font-mono" />
      </label>
      <label class="space-y-1">
        <span class={cls.label}>发件人</span>
        <input bind:value={from} placeholder="留空则同账号；可写 名称 <地址>" spellcheck="false" class="{cls.field} font-mono" />
      </label>
      <label class="space-y-1">
        <span class={cls.label}>收件人</span>
        <input bind:value={to} placeholder="发送测试邮件时必填" spellcheck="false" class="{cls.field} font-mono" />
      </label>
    </div>

    <div class="flex items-center gap-2">
      <button class={cls.btn} disabled={!canVerify} onclick={() => run(null)}>仅验证连接与登录</button>
      <button class={cls.btnPrimary} disabled={!canSend} onclick={() => run(to)}>
        <Icon name="send" size={15} />发送测试邮件
      </button>
      {#if running}<span class="text-xs text-slate-400">测试中…</span>{/if}
    </div>
  </div>

  {#if err}
    <p class="mt-4 rounded-lg bg-red-50 px-3 py-2 text-sm text-red-600 dark:bg-red-950/40 dark:text-red-400">{err}</p>
  {/if}

  {#if report}
    <div class="{cls.card} mt-4 px-4 py-2">
      {#each report.steps as s (s.step)}
        <div class="border-b border-slate-100 py-2 last:border-0 dark:border-slate-800">
          <div class="flex items-center gap-3 text-sm">
            <span class="w-32 shrink-0 {s.ok ? 'text-emerald-600 dark:text-emerald-400' : 'text-red-600 dark:text-red-400'}">
              {s.ok ? "✓" : "✗"} {STEP_LABEL[s.step]}
            </span>
            <span class="flex-1 select-text break-all font-mono text-slate-700 dark:text-slate-200">{s.detail}</span>
            <span class="shrink-0 text-xs text-slate-400">{s.timeMs} ms</span>
            <CopyButton text={s.detail} />
          </div>
          {#if !s.ok}
            <p class="mt-1 pl-35 text-xs text-slate-500 dark:text-slate-400">{FAILURE_HINT[s.step]}</p>
          {/if}
        </div>
      {/each}
    </div>
    {#if mailAccepted}
      <p class="mt-2 text-xs text-slate-400">服务器已接受邮件，是否送达请到收件箱（含垃圾邮件）确认。</p>
    {/if}

    <div class="{cls.card} mt-4 px-4 py-3">
      <div class="flex items-center gap-2">
        <span class="flex-1 {cls.label}">协议通讯日志（C 客户端 / S 服务器，密码已隐去）</span>
        <span class="text-xs text-slate-400">复制全部诊断信息</span>
        <CopyButton text={diagnosticText} />
      </div>
      {#if report.log.length}
        <div class="mt-2 max-h-80 select-text overflow-y-auto font-mono text-xs">
          {#each report.log as line, i (i)}
            <div class="whitespace-pre-wrap break-all {line.direction === 'client' ? 'text-indigo-600 dark:text-indigo-300' : 'text-slate-700 dark:text-slate-200'}">{formatLogLine(line)}</div>
          {/each}
        </div>
      {:else}
        <p class="mt-2 text-xs text-slate-400">未收发任何 SMTP 数据：网络不通、TLS 握手失败，或加密方式与端口不匹配。</p>
      {/if}
    </div>
  {/if}
</ToolPanel>
