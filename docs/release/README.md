# CodeAgentCLI Desktop — 发布与分发

> 状态：Phase 5 本地/内部发布基线（本地 ad-hoc 签名、手动更新）
> 适用版本：0.1.x（应用标识 `com.codeagentcli.desktop`）
> 相关文档：[设计总览](../design/desktop/README.md) · [E2E 检查清单](../e2e-checklist.md)

本文档覆盖更名后的身份、数据目录迁移、构建产物、平台签名与更新器启用方式。仓库中不保存任何私钥、证书或真实更新源 URL。

> **当前范围决策**：暂不购买 Apple Developer / Windows 代码签名证书，macOS 使用本地 ad-hoc 签名、Windows 按未签名本地/内部使用；暂不启用自动更新，用户手动下载安装包覆盖更新。正式对外分发所需的步骤保留在下文，未来按需启用。

---

## 1. 产品身份

| 项 | 值 |
|---|---|
| 产品名（`productName` / 窗口标题） | `CodeAgentCLI Desktop` |
| 应用标识（`identifier`） | `com.codeagentcli.desktop` |
| 数据目录（Tauri `app_data_dir()`） | macOS `~/Library/Application Support/com.codeagentcli.desktop/` · Windows `%APPDATA%/com.codeagentcli.desktop/` · Linux `~/.local/share/com.codeagentcli.desktop/` |
| 数据库文件 | `agent_swarm.db`（文件名保持不变，旧数据无需转换） |
| 历史标识 | `com.agentswarm.app`、`com.miragenty.app` |
| 最低 macOS 版本 | 12.0 |

应用名、窗口标题、`index.html` 标题、诊断包标题与 i18n `appTitle` 均已统一为 CodeAgentCLI Desktop。Rust crate / 仓库目录名 `agent_swarm` 为内部标识，保持不改以免破坏脚本与日志约定。

---

## 2. 旧数据迁移

启动时在打开数据库与配置之前执行 `src-tauri/src/data_migration.rs::migrate_from_legacy_identifiers`：

1. 按 `com.agentswarm.app` → `com.miragenty.app` 顺序寻找**包含 `agent_swarm.db`** 的同级目录；
2. 若新数据目录已有 `agent_swarm.db`，或已有 `.data-migrated-from` 标记，则直接跳过；
3. 否则递归复制旧目录到新目录：
   - 不覆盖新目录中已存在的文件；
   - 跳过符号链接与旧标记文件；
   - 成功后写入 `.data-migrated-from`（内容 `migrated-from=<旧标识>`）；
4. 复制失败不影响启动（记录 warn，使用全新数据目录）；旧目录保持原样，不做删除或移动。

验证命令：

```bash
cd src-tauri
cargo test --lib data_migration -- --test-threads=1
```

涉及场景：空目录首次迁移、优先选择较新的旧标识、已有新库不迁移、已有文件不覆盖、无数据库的目录跳过、标记防止重复迁移。

> 发布说明中应告知用户：升级后首次启动会自动复制旧数据；如果希望从干净状态开始，可在启动前删除旧数据目录或跳过该步骤后自行清理新目录。

---

## 3. 本地构建与产物

前置依赖见根目录 [README](../../README.md#install)。推荐步骤：

```bash
pnpm install
pnpm tsc --noEmit
pnpm lint
pnpm test

cd src-tauri
cargo check --lib
cargo test --lib -- --test-threads=1
cd ..

# 完整打包（含内置 rg 资源）
pnpm bundle
```

产物位置（`src-tauri/target/release/bundle/`）：

- macOS：`dmg/CodeAgentCLI Desktop_<version>_*.dmg`、`macos/CodeAgentCLI Desktop.app`
- Windows：`msi/` / `nsis/` 安装包
- Linux：`deb/`、`rpm/`、`appimage/`

`pnpm bundle` 会先执行 `scripts/fetch-rg.mjs` 并把 dmg 复制到 `pkg/`。`tauri.conf.json` 的 `bundle.resources` 打包 `vendor/rg/bin/**/*`，离线环境不得依赖系统 PATH 中的 rg。

> DMG 打包说明：`bundle_dmg.sh` 默认会用 Finder AppleScript 调整窗口布局，在无交互/受限会话中可能失败。`bundle` 脚本已设置 `CI=true`（Tauri 会传入 `--skip-jenkins` 跳过该步骤），仍生成可挂载、可拖拽安装的标准 DMG；本地如需图形化布局可手动执行 `pnpm tauri build` 且不设置 `CI`。已验证：`CI=true pnpm tauri build --bundles dmg` 退出码 0，产物为 `src-tauri/target/release/bundle/dmg/CodeAgentCLI Desktop_0.1.0_aarch64.dmg`。

发布前还必须在真机上手工走一遍 [docs/e2e-checklist.md](../e2e-checklist.md)，重点覆盖：

- Thread 单 agent 流式对话、内联审批、session resume；
- Thread → Promote to Mission → Mission 工作区全阶段 → 自动回到 origin Thread 并展示 handoff 结果卡；
- 运行中 Thread 消息路由为 Mission note；
- Approval Center 与 MissionChatPanel 的 escalation 确认/拒绝走同一条链路；
- 旧标识数据目录迁移后 Mission / Thread / 配置完整可读。

---

## 4. 代码签名

当前 `tauri.conf.json` 中 `bundle.macOS.signingIdentity` 为 `"-"`，仅用于本地开发时的临时（ad-hoc）签名，**不可用于正式分发**。发布流水线需要覆盖为正式身份。

### macOS（Developer ID + Notarization）

在发布环境提供：

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: <Name> (<TEAM_ID>)"
export APPLE_CERTIFICATE="<base64 .p12>"
export APPLE_CERTIFICATE_PASSWORD="<password>"
export APPLE_ID="<apple-id>"
export APPLE_PASSWORD="<app-specific-password>"
export APPLE_TEAM_ID="<TEAM_ID>"
```

注意：

- 若配置中的 `"-"` 覆盖了环境变量，发布构建前应将其从 `tauri.conf.json` 移除或改为正式身份；
- macOS 12+ 的 notarization 需要 `notarytool` 可用的 Xcode Command Line Tools；
- 验证：`spctl -a -vv "src-tauri/target/release/bundle/macos/CodeAgentCLI Desktop.app"` 与 `xcrun stapler validate`。

### Windows

准备 Authenticode 证书（EV 或 OV），在发布环境设置 Tauri 支持的证书环境变量（如 `TAURI_SIGNING_PRIVATE_KEY` 用于 updater 更新包；代码签名证书按 Tauri 2 文档配置 `certificateThumbprint` / `digestAlgorithm` / `timestampUrl`，或使用 `signtool` 后置签名）。验证 `signtool verify /pa /v <installer>`。

### Linux

`deb` / `rpm` / `AppImage` 一般不强制代码签名；若使用 AppImage 发布，建议同时发布校验和（SHA-256）。

---

## 5. 自动更新器（Updater）

当前仓库**尚未启用** updater 插件（避免在缺少公钥和更新源时破坏本地开发构建）。**当前决策：手动更新**（用户下载新版安装包覆盖安装），暂不接入自动更新。未来需要时按以下步骤接入 Tauri 2 updater：

1. 生成签名密钥对（私钥只存 CI Secret，公钥写入配置）：

   ```bash
   pnpm tauri signer generate -w ~/.tauri/codeagentcli.key
   ```

2. 添加依赖：

   ```bash
   pnpm add @tauri-apps/plugin-updater
   cd src-tauri && cargo add tauri-plugin-updater
   ```

3. 在 `src-tauri/src/lib.rs` 注册插件：

   ```rust
   .plugin(tauri_plugin_updater::Builder::new().build())
   ```

4. `src-tauri/capabilities/default.json` 的 `permissions` 增加 `"updater:default"`。

5. `src-tauri/tauri.conf.json` 增加（值来自实际发布环境）：

   ```json
   "plugins": {
     "updater": {
       "pubkey": "<public key from signer generate>",
       "endpoints": [
         "https://<your-host>/codeagentcli-desktop/latest.json"
       ]
     }
   }
   ```

6. CI 构建时注入 `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，使打包生成 `.sig` 与 `latest.json` 所需的元数据；将安装包、`.sig` 和 `latest.json` 一起上传到 endpoints 指向的静态站点 / Release。

7. 在前端接入 `@tauri-apps/plugin-updater` 的 `check()` / `downloadAndInstall()`（可放在 Settings → About 区域），并在发布清单中记录更新日志。

验证：用旧版本打包安装，指向测试更新源，确认能检测到新版本、校验签名并完成安装；确认签名不匹配的包被拒绝。

---

## 6. 发布检查清单

- [ ] 版本号同步更新：`package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`
- [x] `pnpm tsc --noEmit`、pnpm lint、pnpm test 通过（2026-12-29：tsc / eslint 通过，vitest 9 files / 85 tests passed）
- [x] `cargo test --lib -- --test-threads=1` 全绿（2026-12-29：953 passed / 0 failed / 7 ignored）
- [x] `data_migration` 单元测试通过（6 passed）；真机旧标识目录迁移仍需在发布机复验
- [ ] 手工执行 `docs/e2e-checklist.md` 全流程
- [x] 签名策略已确认：macOS 使用本地 ad-hoc 签名；Windows 暂不签名（仅本地/内部使用）——正式对外分发时再补
- [x] 更新策略已确认：手动下载安装包覆盖更新，不启用 `tauri-plugin-updater`
- [x] 本地生成安装包与 DMG（ad-hoc 签名），产物可挂载；校验和与 Release Notes 待正式发布时生成
- [ ]（仅正式对外发布时）tag / GitHub Release 与 Release Notes

## 7. 当前范围决策与剩余验证项

**已接受的范围裁剪（非阻塞）**：

1. **macOS**：不购买 Apple Developer 账号，使用本地 ad-hoc 签名（`signingIdentity: "-"`）；本机可直接运行，其他 Mac 需右键打开或移除 quarantine 属性。
2. **Windows**：暂不做 Authenticode 签名，仅在本地/内部使用，首次运行可能需点“更多信息 → 仍要运行”。
3. **自动更新**：已明确不启用，采用手动更新；`tauri-plugin-updater` 接入步骤保留在第 5 节，未来需要时再启用。

**剩余待验证（本地即可完成）**：

- [ ] 在真机按 `docs/e2e-checklist.md` 走通：日常单 agent 任务、Thread → Promote to Mission 完整阶段、审批、handoff 回 Thread、follow-up
- [ ] 如有旧 AgentSwarm 数据目录，真机启动验证自动迁移（也可手工构造 `~/Library/Application Support/com.agentswarm.app/agent_swarm.db` 验证）
- [ ] 确认 DMG 挂载 / 拖入 Applications / 重启后数据仍在

对外分发前（非当前范围）需在 Release Notes 标注：本地 ad-hoc 签名、未签名 Windows 包、手动更新。
