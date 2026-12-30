import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../components/ui/Button";
import { Input } from "../components/ui/Input";
import { Badge } from "../components/ui/Badge";
import { HintTooltip } from "../components/ui/HintTooltip";
import { ApprovalPolicySection } from "../components/approval";
import { DeveloperSection } from "../components/settings/DeveloperSection";
import { DiagnosticsSection } from "../components/settings/DiagnosticsSection";
import { LanguageSection } from "../components/settings/LanguageSection";
import { ReworkSection } from "../components/settings/ReworkSection";
import { RuntimeSection } from "../components/settings/RuntimeSection";
import { commands, type ConfigResponse, type TestLlmConnectionResponse } from "../ipc";
import { formatBackendError } from "../i18n";
import { useUiStore } from "../stores/ui-store";
import styles from "./SettingsView.module.css";

type TestResult =
  | { state: "idle" }
  | { state: "running" }
  | { state: "ok"; data: TestLlmConnectionResponse }
  | { state: "error"; message: string };

type Feedback = { kind: "success" | "error"; text: string } | null;

/** DeepSeek official API quick preset. */
const DEEPSEEK_PROVIDER = "deepseek";
const DEEPSEEK_BASE_URL = "https://api.deepseek.com";
const DEEPSEEK_DEFAULT_MODEL = "deepseek-v4-flash";

/** Accept only absolute http(s) endpoints; empty falls back to backend default. */
function validateBaseUrl(value: string): boolean {
  const trimmed = value.trim();
  if (!trimmed) return true;
  try {
    const url = new URL(trimmed);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

export function SettingsView() {
  const { t } = useTranslation("settings");
  const { t: tc } = useTranslation("common");

  const [config, setConfig] = useState<ConfigResponse | null>(null);
  const [apiKey, setApiKey] = useState("");
  const [showApiKey, setShowApiKey] = useState(false);
  const [savingKey, setSavingKey] = useState(false);
  const [savingConfig, setSavingConfig] = useState(false);
  const [keyFeedback, setKeyFeedback] = useState<Feedback>(null);
  const [configFeedback, setConfigFeedback] = useState<Feedback>(null);
  const [testResult, setTestResult] = useState<TestResult>({ state: "idle" });

  const resetTestResult = () => {
    setTestResult((r) => (r.state === "idle" ? r : { state: "idle" }));
  };

  const [provider, setProvider] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [defaultModel, setDefaultModel] = useState("");
  const [maxAgents, setMaxAgents] = useState("");
  const [maxSteps, setMaxSteps] = useState("");
  const [agentTimeout, setAgentTimeout] = useState("");
  const [stepIdle, setStepIdle] = useState("");
  // 单次输出上限：agent 链路与 planner 链路分开。之所以必须出现在 UI 上，
  // 是因为撞顶时的错误提示会明确让用户"来 Settings 调大"——提示指向一个
  // 不存在的输入框比不提示更糟。
  const [agentMaxOutput, setAgentMaxOutput] = useState("");
  const [plannerMaxOutput, setPlannerMaxOutput] = useState("");
  // P0-2 / P1-2: 把这三个字段也纳入 dirty diff，避免改了不保存的体验割裂。
  const [outputTokenBudget, setOutputTokenBudget] = useState("");
  const [fallbackModel, setFallbackModel] = useState("");
  const [fallbackSticky, setFallbackSticky] = useState(true);

  const baseUrlInvalid = !validateBaseUrl(baseUrl);
  const providerChanged = !!config && provider.trim() !== config.provider;
  const deepSeekPresetActive =
    provider.trim() === DEEPSEEK_PROVIDER &&
    baseUrl.trim().replace(/\/+$/, "") === DEEPSEEK_BASE_URL;

  // dirty 通过比较"当前 form 值"与"后端最近一次返回值"派生出来，
  // 避免某次 markDirty 后忘记 reset 导致 Save 按钮卡住。
  const configDirty =
    !!config &&
    (provider !== config.provider ||
      baseUrl !== config.base_url ||
      defaultModel !== config.default_model ||
      maxAgents !== String(config.max_concurrent_agents) ||
      maxSteps !== String(config.max_agent_steps) ||
      agentTimeout !== String(config.agent_timeout_seconds) ||
      stepIdle !== String(config.agent_step_idle_seconds) ||
      agentMaxOutput !== String(config.agent_max_output_tokens) ||
      plannerMaxOutput !== String(config.planner_max_output_tokens) ||
      outputTokenBudget !== String(config.agent_output_token_budget) ||
      fallbackModel !== config.agent_fallback_model ||
      fallbackSticky !== config.agent_fallback_sticky);

  const applyConfig = (c: ConfigResponse) => {
    setConfig(c);
    setProvider(c.provider);
    setBaseUrl(c.base_url);
    setDefaultModel(c.default_model);
    setMaxAgents(String(c.max_concurrent_agents));
    setMaxSteps(String(c.max_agent_steps));
    setAgentTimeout(String(c.agent_timeout_seconds));
    setStepIdle(String(c.agent_step_idle_seconds));
    setAgentMaxOutput(String(c.agent_max_output_tokens));
    setPlannerMaxOutput(String(c.planner_max_output_tokens));
    setOutputTokenBudget(String(c.agent_output_token_budget));
    setFallbackModel(c.agent_fallback_model);
    setFallbackSticky(c.agent_fallback_sticky);
  };

  useEffect(() => {
    commands.getConfig().then(applyConfig).catch(console.error);
  }, []);

  // Saved toast auto-dismisses so it doesn't linger over subsequent sections.
  useEffect(() => {
    if (configFeedback?.kind !== "success") return;
    const timer = window.setTimeout(() => setConfigFeedback(null), 3000);
    return () => window.clearTimeout(timer);
  }, [configFeedback]);

  const applyDeepSeekPreset = () => {
    setProvider(DEEPSEEK_PROVIDER);
    setBaseUrl(DEEPSEEK_BASE_URL);
    setDefaultModel(DEEPSEEK_DEFAULT_MODEL);
    setConfigFeedback(null);
    resetTestResult();
  };

  const handleSaveKey = async () => {
    if (!apiKey.trim() || !config || baseUrlInvalid) return;
    setSavingKey(true);
    setKeyFeedback(null);
    try {
      const nextProvider = provider.trim() || config.provider;
      const nextBaseUrl = baseUrl.trim() || config.base_url;
      const nextModel = defaultModel.trim() || config.default_model;
      const connectionDirty =
        nextProvider !== config.provider ||
        nextBaseUrl !== config.base_url ||
        nextModel !== config.default_model;

      // Saving a key for the currently selected form endpoint commits the
      // connection trio first, so "just paste the key" works without a second
      // save pass (e.g. DeepSeek official preset).
      if (connectionDirty) {
        await commands.updateConfig({
          provider: nextProvider,
          base_url: nextBaseUrl,
          default_model: nextModel,
        });
        const fresh = await commands.getConfig();
        // Only adopt the connection fields so unrelated unsaved edits stay intact.
        setConfig((c) =>
          c
            ? {
                ...c,
                provider: fresh.provider,
                base_url: fresh.base_url,
                default_model: fresh.default_model,
              }
            : fresh,
        );
        setProvider(fresh.provider);
        setBaseUrl(fresh.base_url);
        setDefaultModel(fresh.default_model);
      }

      await commands.setApiKey({ provider: nextProvider, key: apiKey.trim() });
      setConfig((c) =>
        c
          ? {
              ...c,
              provider: nextProvider,
              base_url: nextBaseUrl,
              default_model: nextModel,
              has_api_key: true,
            }
          : c,
      );
      // 让 MissionsView 顶部的引导 banner 立刻消失
      useUiStore.getState().setApiKeyConfigured(true);
      setApiKey("");
      setShowApiKey(false);
      setKeyFeedback({ kind: "success", text: t("saveKeySuccess") });
    } catch (e) {
      setKeyFeedback({
        kind: "error",
        text: tc("errorPrefix", { message: formatBackendError(e) }),
      });
    } finally {
      setSavingKey(false);
    }
  };

  const handleSaveConfig = async () => {
    if (baseUrlInvalid) return;
    setSavingConfig(true);
    setConfigFeedback(null);
    try {
      await commands.updateConfig({
        provider: provider.trim(),
        base_url: baseUrl.trim(),
        default_model: defaultModel.trim(),
        max_concurrent_agents: parseInt(maxAgents, 10) || 4,
        max_agent_steps: parseInt(maxSteps, 10) || 80,
        agent_timeout_seconds: parseInt(agentTimeout, 10) || 1800,
        agent_step_idle_seconds: Math.max(0, parseInt(stepIdle, 10) || 0),
        // 空串 / NaN 落回默认值而非 0——0 会被后端 clamp 到 1024，用户看到
        // 一个自己没填过的数字，不如直接给回默认。
        agent_max_output_tokens: parseInt(agentMaxOutput, 10) || 16384,
        planner_max_output_tokens: parseInt(plannerMaxOutput, 10) || 16384,
        // P0-2 / P1-2: empty string + parseInt = NaN，用 || 0 / "" 兜底。
        // 后端 update_config 会 clamp 上限并把空字符串当作 "关闭"。
        agent_output_token_budget: Math.max(0, parseInt(outputTokenBudget, 10) || 0),
        agent_fallback_model: fallbackModel.trim(),
        agent_fallback_sticky: fallbackSticky,
      });
      // 关键：保存后立刻 refetch，让 form 显示后端真实持久化的值
      // （后端会做 clamp / 大小写规范化等修正），这样 dirty 状态自然 reset
      const fresh = await commands.getConfig();
      applyConfig(fresh);
      setConfigFeedback({ kind: "success", text: t("configSavedHint") });
    } catch (e) {
      setConfigFeedback({
        kind: "error",
        text: tc("errorPrefix", { message: formatBackendError(e) }),
      });
    } finally {
      setSavingConfig(false);
    }
  };

  const handleDiscardChanges = () => {
    if (config) applyConfig(config);
    setConfigFeedback(null);
  };

  const handleTestConnection = async () => {
    if (baseUrlInvalid) return;
    setTestResult({ state: "running" });
    try {
      // 发送当前 form 值（snake_case），后端缺省回退到 saved config，
      // 这样用户不必先保存就能预试新的 provider/url/model 组合。
      const data = await commands.testLlmConnection({
        provider: provider.trim() || undefined,
        base_url: baseUrl.trim() || undefined,
        model: defaultModel.trim() || undefined,
      });
      setTestResult({ state: "ok", data });
    } catch (e) {
      setTestResult({ state: "error", message: formatBackendError(e) });
    }
  };

  return (
    <div className={styles.container} data-component="SettingsView">
      <header className={styles.pageHeader}>
        <div>
          <h1 className={styles.pageTitle}>{t("title")}</h1>
          <p className={styles.pageSubtitle}>{t("pageSubtitle")}</p>
        </div>
      </header>

      {/* Connection card: provider / base URL / default model / test */}
      <section className={styles.section}>
        <div className={styles.sectionHeader}>
          <div className={styles.sectionTitleRow}>
            <h2 className={styles.sectionTitle}>{t("providerHeader")}</h2>
            <HintTooltip text={t("connectionIntro")} ariaLabel={t("connectionIntro")} />
          </div>
        </div>

        <div className={styles.presetRow}>
          <span className={styles.fieldLabel}>{t("quickPresetLabel")}</span>
          <button
            type="button"
            className={`${styles.presetChip} ${deepSeekPresetActive ? styles.presetChipActive : ""}`}
            onClick={applyDeepSeekPreset}
            aria-pressed={deepSeekPresetActive}
          >
            <span className={styles.presetName}>{t("presetDeepSeekName")}</span>
            <span className={styles.presetMeta}>{t("presetDeepSeekMeta")}</span>
          </button>
        </div>

        <div className={styles.fieldGrid}>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-provider">
                {t("providerNameLabel")}
              </label>
              <HintTooltip text={t("providerHint")} ariaLabel={t("providerHint")} />
            </div>
            <Input
              id="settings-provider"
              className={styles.monoInput}
              value={provider}
              onChange={(e) => {
                setProvider(e.target.value);
                resetTestResult();
              }}
              placeholder={t("providerPlaceholder")}
              autoComplete="off"
              spellCheck={false}
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-base-url">
                {t("baseUrlLabel")}
              </label>
              <HintTooltip text={t("baseUrlHint")} ariaLabel={t("baseUrlHint")} />
            </div>
            <Input
              id="settings-base-url"
              className={styles.monoInput}
              value={baseUrl}
              onChange={(e) => {
                setBaseUrl(e.target.value);
                resetTestResult();
              }}
              placeholder={t("baseUrlPlaceholder")}
              error={baseUrlInvalid ? t("baseUrlInvalid") : undefined}
              inputMode="url"
              autoComplete="off"
              spellCheck={false}
            />
          </div>
        </div>

        <div className={styles.field}>
          <div className={styles.fieldLabelRow}>
            <label className={styles.fieldLabel} htmlFor="settings-model">
              {t("modelLabel")}
            </label>
            <HintTooltip text={t("modelHint")} ariaLabel={t("modelHint")} />
          </div>
          <Input
            id="settings-model"
            className={styles.monoInput}
            value={defaultModel}
            onChange={(e) => {
              setDefaultModel(e.target.value);
              resetTestResult();
            }}
            placeholder={t("modelPlaceholder")}
            autoComplete="off"
            spellCheck={false}
          />
        </div>

        <div className={styles.testBar}>
          <Button
            variant="secondary"
            size="sm"
            onClick={handleTestConnection}
            disabled={testResult.state === "running" || baseUrlInvalid}
          >
            {testResult.state === "running" ? t("testingConnection") : t("testConnection")}
          </Button>
          <HintTooltip text={t("testConnectionHint")} ariaLabel={t("testConnectionHint")} />
        </div>

        {testResult.state === "ok" && (
          <div className={`${styles.testResult} ${styles.testResultOk}`} role="status">
            <span className={styles.resultDot} aria-hidden="true" />
            <div>
              <p className={styles.testResultLine}>
                {t("testConnectionSuccess", {
                  latency: testResult.data.latency_ms,
                  input: testResult.data.usage.input_tokens,
                  output: testResult.data.usage.output_tokens,
                })}
              </p>
              {testResult.data.sample_text && (
                <p className={styles.testResultReply}>
                  {t("testConnectionReply", { text: testResult.data.sample_text })}
                </p>
              )}
            </div>
          </div>
        )}
        {testResult.state === "error" && (
          <div className={`${styles.testResult} ${styles.testResultErr}`} role="alert">
            <span className={styles.resultDot} aria-hidden="true" />
            <div>
              <p className={styles.testResultLine}>{testResult.message}</p>
              <p className={styles.testResultReply}>{t("testConnectionUnsavedHint")}</p>
            </div>
          </div>
        )}
      </section>

      {/* API key card */}
      <section className={styles.section}>
        <div className={styles.sectionHeader}>
          <div className={styles.sectionTitleRow}>
            <h2 className={styles.sectionTitle}>{t("apiKeysHeader")}</h2>
            <HintTooltip text={t("apiKeysIntro")} ariaLabel={t("apiKeysIntro")} />
          </div>
          <Badge variant={config?.has_api_key ? "success" : "warning"}>
            {config?.has_api_key ? t("apiKeyConfigured") : t("apiKeyMissing")}
          </Badge>
        </div>

        <div className={styles.field}>
          <div className={styles.fieldLabelRow}>
            <label className={styles.fieldLabel} htmlFor="settings-api-key">
              {t("apiKeyLabel")}
              {config?.provider && <span className={styles.providerChip}>{config.provider}</span>}
            </label>
            <HintTooltip text={t("apiKeyAutoSaveHint")} ariaLabel={t("apiKeyAutoSaveHint")} />
          </div>
          <div className={styles.keyRow}>
            <div className={styles.keyInputWrap}>
              <Input
                id="settings-api-key"
                className={styles.monoInput}
                type={showApiKey ? "text" : "password"}
                placeholder={t("apiKeyPlaceholder")}
                value={apiKey}
                onChange={(e) => {
                  setApiKey(e.target.value);
                  setKeyFeedback(null);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void handleSaveKey();
                }}
                autoComplete="off"
                spellCheck={false}
              />
              <button
                type="button"
                className={styles.keyToggle}
                onClick={() => setShowApiKey((v) => !v)}
                aria-label={showApiKey ? t("hideKey") : t("showKey")}
                aria-pressed={showApiKey}
                tabIndex={-1}
              >
                {showApiKey ? t("hideKey") : t("showKey")}
              </button>
            </div>
            <Button
              variant="primary"
              size="md"
              onClick={handleSaveKey}
              disabled={savingKey || !apiKey.trim() || !config || baseUrlInvalid}
            >
              {savingKey ? tc("saving") : t("saveKey")}
            </Button>
          </div>
          {providerChanged && (
            <p className={styles.warningText}>
              {t("apiKeyProviderMismatch", {
                saved: config?.provider ?? "",
                current: provider.trim() || "—",
              })}
            </p>
          )}
          {keyFeedback && (
            <p
              className={
                keyFeedback.kind === "success" ? styles.feedbackSuccess : styles.feedbackError
              }
              role={keyFeedback.kind === "error" ? "alert" : "status"}
            >
              {keyFeedback.text}
            </p>
          )}
        </div>
      </section>

      {/* Runtime agent limits */}
      <section className={styles.section}>
        <div className={styles.sectionHeader}>
          <div className={styles.sectionTitleRow}>
            <h2 className={styles.sectionTitle}>{t("agentsHeader")}</h2>
            <HintTooltip text={t("agentsIntro")} ariaLabel={t("agentsIntro")} />
          </div>
        </div>
        <div className={styles.fieldGrid}>
          <div className={styles.field}>
            <label className={styles.fieldLabel} htmlFor="settings-max-agents">
              {t("maxAgentsLabel")}
            </label>
            <Input
              id="settings-max-agents"
              type="number"
              value={maxAgents}
              onChange={(e) => setMaxAgents(e.target.value)}
              placeholder="4"
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-max-steps">
                {t("maxStepsLabel")}
              </label>
              <HintTooltip text={t("maxStepsHint")} ariaLabel={t("maxStepsHint")} />
            </div>
            <Input
              id="settings-max-steps"
              type="number"
              value={maxSteps}
              onChange={(e) => setMaxSteps(e.target.value)}
              placeholder="80"
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-agent-timeout">
                {t("agentTimeoutLabel")}
              </label>
              <HintTooltip text={t("agentTimeoutHint")} ariaLabel={t("agentTimeoutHint")} />
            </div>
            <Input
              id="settings-agent-timeout"
              type="number"
              value={agentTimeout}
              onChange={(e) => setAgentTimeout(e.target.value)}
              placeholder="1800"
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-step-idle">
                {t("stepIdleLabel")}
              </label>
              <HintTooltip text={t("stepIdleHint")} ariaLabel={t("stepIdleHint")} />
            </div>
            <Input
              id="settings-step-idle"
              type="number"
              value={stepIdle}
              onChange={(e) => setStepIdle(e.target.value)}
              placeholder="60"
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-agent-max-output">
                {t("agentMaxOutputLabel")}
              </label>
              <HintTooltip text={t("agentMaxOutputHint")} ariaLabel={t("agentMaxOutputHint")} />
            </div>
            <Input
              id="settings-agent-max-output"
              type="number"
              value={agentMaxOutput}
              onChange={(e) => setAgentMaxOutput(e.target.value)}
              placeholder="16384"
            />
          </div>
          <div className={styles.field}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor="settings-planner-max-output">
                {t("plannerMaxOutputLabel")}
              </label>
              <HintTooltip text={t("plannerMaxOutputHint")} ariaLabel={t("plannerMaxOutputHint")} />
            </div>
            <Input
              id="settings-planner-max-output"
              type="number"
              value={plannerMaxOutput}
              onChange={(e) => setPlannerMaxOutput(e.target.value)}
              placeholder="16384"
            />
          </div>
        </div>
      </section>

      <RuntimeSection />

      {/* Single-Agent Uplift P0-2 + P1-2: 这两个 section 紧跟 agents block，
          因为它们调节的是 agent 循环行为而非 provider 凭据。Apple 风格遵循
          "相关配置就近放置"——把它们塞到 LanguageSection 之后会割裂语义。 */}
      <section className={styles.section}>
        <div className={styles.sectionHeader}>
          <div className={styles.sectionTitleRow}>
            <h2 className={styles.sectionTitle}>{t("outputTokenBudgetHeader")}</h2>
            <HintTooltip
              text={t("outputTokenBudgetIntro")}
              ariaLabel={t("outputTokenBudgetIntro")}
            />
          </div>
        </div>
        <div className={styles.field}>
          <div className={styles.fieldLabelRow}>
            <label className={styles.fieldLabel} htmlFor="settings-output-budget">
              {t("outputTokenBudgetLabel")}
            </label>
            <HintTooltip text={t("outputTokenBudgetHint")} ariaLabel={t("outputTokenBudgetHint")} />
          </div>
          <Input
            id="settings-output-budget"
            type="number"
            value={outputTokenBudget}
            onChange={(e) => setOutputTokenBudget(e.target.value)}
            placeholder="0"
            min={0}
            max={1000000}
          />
        </div>
      </section>

      <section className={styles.section}>
        <div className={styles.sectionHeader}>
          <div className={styles.sectionTitleRow}>
            <h2 className={styles.sectionTitle}>{t("fallbackHeader")}</h2>
            <HintTooltip text={t("fallbackIntro")} ariaLabel={t("fallbackIntro")} />
          </div>
        </div>
        <div className={styles.field}>
          <div className={styles.fieldLabelRow}>
            <label className={styles.fieldLabel} htmlFor="settings-fallback-model">
              {t("fallbackModelLabel")}
            </label>
            <HintTooltip text={t("fallbackModelHint")} ariaLabel={t("fallbackModelHint")} />
          </div>
          <Input
            id="settings-fallback-model"
            className={styles.monoInput}
            value={fallbackModel}
            onChange={(e) => setFallbackModel(e.target.value)}
            placeholder="(disabled)"
            autoComplete="off"
            spellCheck={false}
          />
        </div>
        <div className={styles.field}>
          <div className={styles.fieldLabelRow}>
            <span className={styles.fieldLabel}>{t("fallbackStickyLabel")}</span>
            <HintTooltip text={t("fallbackStickyHint")} ariaLabel={t("fallbackStickyHint")} />
          </div>
          <div className={styles.segment} role="radiogroup">
            <button
              type="button"
              role="radio"
              aria-checked={fallbackSticky}
              className={`${styles.segmentOption} ${fallbackSticky ? styles.segmentOptionActive : ""}`}
              onClick={() => setFallbackSticky(true)}
            >
              {t("fallbackStickyOn")}
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={!fallbackSticky}
              className={`${styles.segmentOption} ${!fallbackSticky ? styles.segmentOptionActive : ""}`}
              onClick={() => setFallbackSticky(false)}
            >
              {t("fallbackStickyOff")}
            </button>
          </div>
        </div>
      </section>

      <ReworkSection />
      <ApprovalPolicySection />
      <LanguageSection />
      <DiagnosticsSection />
      <DeveloperSection />

      {/* sticky 底部保存栏：dirty 时浮现，scroll 不掉。
          关键 UX 修复：之前的 saveRow 嵌在 form 中段，
          用户在 Provider 区编辑后看不到隐藏在下面的按钮，误以为"无法保存" */}
      {configDirty && (
        <div className={styles.stickySaveBar} role="region" aria-live="polite">
          <div className={styles.stickyStatus}>
            <span className={styles.dirtyDot} aria-hidden="true" />
            <span className={styles.stickyHint}>{t("configDirtyHint")}</span>
            {baseUrlInvalid && <span className={styles.stickyError}>{t("baseUrlInvalid")}</span>}
            {configFeedback && configFeedback.kind === "error" && (
              <span className={styles.stickyError}>{configFeedback.text}</span>
            )}
          </div>
          <div className={styles.stickyActions}>
            <Button
              variant="ghost"
              size="sm"
              onClick={handleDiscardChanges}
              disabled={savingConfig}
            >
              {t("discardChanges")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              onClick={handleSaveConfig}
              disabled={savingConfig || baseUrlInvalid}
            >
              {savingConfig ? tc("saving") : t("saveConfig")}
            </Button>
          </div>
        </div>
      )}
      {configFeedback && configFeedback.kind === "success" && !configDirty && (
        <div className={styles.savedToast} role="status">
          {configFeedback.text}
        </div>
      )}
    </div>
  );
}
