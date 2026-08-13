//! Mission 级共享探查缓存（迁移 045）。
//!
//! # 要解决的问题
//!
//! `docs/research/case-studies/2026-05-18-macos-calculator-postmortem.md` §6.4：
//! 同一个 mission 下 tester#1 / #2 / #3 先后撞上**同一个** `internal` 可见性
//! 编译错误，三次都从零开始摸索。并行 agent 之间没有任何共享，各自把同一片
//! 基线代码重读一遍、把同一个坑重踩一遍——17.9M tokens 里有相当一部分花在这。
//!
//! # 三种 kind，三套失效语义
//!
//! | kind | 缓存什么 | 什么时候失效 | 怎么被消费 |
//! |---|---|---|---|
//! | `tool_memo` | 只读探查工具的原始结果 | `base_commit` 变化 | 工具层直接拦截返回 |
//! | `pitfall` | 失败命令的签名 + stderr | 同签名命令成功时删除 | 注入 prompt |
//! | `env_fact` | 构建/测试命令、工具链版本 | 不失效（mission 内） | 注入 prompt |
//!
//! `tool_memo` 绑 commit 而 `pitfall`/`env_fact` 不绑，是因为前者缓存的是
//! **代码快照**，后者描述的是**环境**。环境不随一次 merge 改变。
//!
//! # 正确性边界（worktree 隔离下最容易出错的地方）
//!
//! 每个 agent 跑在自己的 git worktree 里，写操作互不可见。所以：
//!
//! 1. **写工具一律不缓存**——`write_file` / `edit_file` / `shell_exec` 的结果
//!    依赖调用方的 worktree 状态，跨 agent 复用必然错。
//! 2. **写过的路径进入该 agent 的 skip-list**（[`AgentCacheScope`]），它之后
//!    读这些路径一律绕过缓存。否则 A 改了 `foo.rs` 又去读，会拿到 B 之前
//!    缓存的旧内容——比不缓存还糟。
//! 3. **`read_file` 额外比对 mtime + size**，不符视为 miss。
//!
//! 三条合起来把适用域收窄到"没有任何人改过的基线代码"——正好是并行 agent
//! 重复摸索的那部分。**宁可 miss 也不能返回过期内容**：一次错误命中造成的
//! 排查成本远高于多跑一次 grep。

use std::collections::HashSet;

/// 参与 `tool_memo` 缓存的只读探查工具。
///
/// 刻意不含 `shell_exec`——它可以有任意副作用，且同一条命令在不同 worktree
/// 里结果不同。`shell_exec` 只以 `pitfall` 的形式参与缓存（记失败，不记成功）。
pub const MEMOIZABLE_TOOLS: &[&str] = &["list_files", "glob", "grep", "read_file"];

pub const KIND_TOOL_MEMO: &str = "tool_memo";
pub const KIND_PITFALL: &str = "pitfall";
pub const KIND_ENV_FACT: &str = "env_fact";

/// 命中标记。拼在缓存内容前面，让模型知道这不是它自己刚跑出来的。
pub const CACHE_HIT_MARKER_PREFIX: &str = "[cached: identical call already made by task";

/// `pitfall` 里保留的 stderr 尾部字节数。报错结论几乎总在最后，
/// 前面是编译进度之类的噪音。
pub const PITFALL_STDERR_TAIL_BYTES: usize = 2048;

/// `tool_memo` 单条 payload 上限。
///
/// 超过就不缓存：LRU 上限是 2000 条，若每条都是几 MB 的整文件读，
/// mission DB 会被撑爆，而这么大的输出本来也不是"重复摸索"的典型形态
/// （典型形态是几十次 grep / list_files）。
pub const TOOL_MEMO_MAX_PAYLOAD_BYTES: usize = 128 * 1024;

/// 一次成功的只读工具输出是否**适合**沉淀成 `tool_memo`。
///
/// 拦掉两类"看着正常、跨 agent 复用却是错的"输出：
///
/// 1. **`file_unchanged_since_last_read` stub**。它是 `read_file` 对*同一个
///    agent* 重读的省 token 优化，正文是"内容跟你上次读的一样，复用之前的输出"。
///    缓存给另一个 agent 就是彻头彻尾的谎话——它根本没读过，没有"之前的输出"
///    可复用，只能再发一轮工具调用去问，比不缓存还费。
/// 2. **`evidence_read_ref`**。正文是一个指向 evidence 目录的路径引用，而
///    evidence root 随 worktree 走，换个 agent 那个路径根本不存在。
///
/// 外加一条体量闸门（[`TOOL_MEMO_MAX_PAYLOAD_BYTES`]）。
pub fn is_cacheable_tool_output(content: &str, meta: Option<&serde_json::Value>) -> bool {
    if content.is_empty() || content.len() > TOOL_MEMO_MAX_PAYLOAD_BYTES {
        return false;
    }
    if let Some(kind) = meta.and_then(|m| m.get("kind")).and_then(|v| v.as_str()) {
        if kind == "evidence_read_ref" {
            return false;
        }
    }
    // stub 是个小 JSON 对象；先做廉价的子串判断再解析，避免对每份大输出都跑 serde。
    if content.contains("file_unchanged_since_last_read") {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(content) {
            if parsed
                .get("file_unchanged_since_last_read")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                return false;
            }
        }
    }
    true
}

pub fn is_memoizable_tool(tool_name: &str) -> bool {
    MEMOIZABLE_TOOLS.contains(&tool_name)
}

/// FNV-1a 64 位。
///
/// 选它不是为了抗碰撞（这是缓存不是签名），而是为了**确定性**：
/// `DefaultHasher` 的输出不保证跨版本稳定，缓存 key 必须在升级后仍然匹配。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// 把 JSON 值规范化成排序过的紧凑字符串。
///
/// `serde_json::to_string` 对 Map 的顺序取决于 feature（默认按插入顺序），
/// `{"path":"a","limit":1}` 和 `{"limit":1,"path":"a"}` 会得到不同字节串——
/// 同一次调用因为 LLM 输出字段顺序不同而 miss。这里显式按 key 排序。
pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .iter()
                .map(|k| format!("{:?}:{}", k, canonical_json(&map[*k])))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        serde_json::Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// `tool_memo` 的 cache key：工具名 + 规范化输入的 FNV 哈希。
pub fn tool_memo_key(tool_name: &str, input: &serde_json::Value) -> String {
    let material = format!("{tool_name}\u{1}{}", canonical_json(input));
    format!("{tool_name}:{:016x}", fnv1a64(material.as_bytes()))
}

/// 从工具输入里抽出它读的文件路径（若有）。
///
/// 用途有二：skip-list 命中判定，以及 `read_file` 的 mtime 校验。
/// 字段名覆盖仓库里几个工具各自的叫法（`path` / `file_path` / `filePath`）。
pub fn extract_target_path(input: &serde_json::Value) -> Option<String> {
    for key in ["path", "file_path", "filePath", "notebook_path"] {
        if let Some(s) = input.get(key).and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// 把一条失败命令归一化成签名，让"同一个坑"在不同 agent 那里得到同一个 key。
///
/// 归一化掉三类噪音，否则每个 agent 的失败都是独一无二的，缓存永远命中不了：
/// - **绝对路径 / worktree 目录**：每个 agent 的 worktree 路径都不同
/// - **行号与十六进制地址**：`error at line 42` vs `line 87` 是同一个坑
/// - **多余空白**
pub fn pitfall_signature(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut chars = command.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '/' {
            // 吃掉整段路径，替换成占位符。保留最后一个路径分量——
            // `cargo test --manifest-path /long/path/Cargo.toml` 里
            // `Cargo.toml` 是有信息量的，前面的目录不是。
            let mut segment = String::new();
            let mut last = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() || next == '"' || next == '\'' {
                    break;
                }
                if next == '/' {
                    last.clear();
                } else {
                    last.push(next);
                }
                segment.push(next);
                chars.next();
            }
            if last.is_empty() {
                out.push_str("<path>");
            } else {
                out.push_str("<path>/");
                out.push_str(&last);
            }
            continue;
        }
        if c.is_ascii_digit() {
            // 连续数字整体折叠成 <n>：行号、端口、临时目录后缀都靠这条抹平。
            while chars.peek().is_some_and(|n| n.is_ascii_digit()) {
                chars.next();
            }
            out.push_str("<n>");
            continue;
        }
        out.push(c);
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// stderr 只留尾部——报错的结论通常在最后，开头往往是无关的编译进度。
pub fn tail_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    // 从 max_bytes 处往前找一个 char 边界，避免切碎 UTF-8。
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// 一个 agent 在本次运行内对缓存的可见性范围。
///
/// 只有一个职责：记住这个 agent 在自己 worktree 里写过哪些路径，
/// 之后对这些路径的读一律绕过缓存。
///
/// 为什么是 per-agent 而不是全局：worktree 是隔离的。A 改了 `foo.rs`
/// 不影响 B 看到的 `foo.rs`，所以 B 仍然可以安全命中 `foo.rs` 的缓存。
/// 做成全局会把命中率白白砍掉一大半。
#[derive(Debug, Default, Clone)]
pub struct AgentCacheScope {
    dirty_paths: HashSet<String>,
}

impl AgentCacheScope {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次写。路径规范化只做去空白 + 去 `./` 前缀——
    /// 更激进的规范化（比如解析成绝对路径）在 worktree 语境下反而危险。
    pub fn mark_written(&mut self, path: &str) {
        let normalized = normalize_path(path);
        if !normalized.is_empty() {
            self.dirty_paths.insert(normalized);
        }
    }

    pub fn is_dirty(&self, path: &str) -> bool {
        self.dirty_paths.contains(&normalize_path(path))
    }

    /// 输入里带的路径是否已被本 agent 写脏。不带路径的调用
    /// （`list_files` 一个目录、`grep` 全仓库）视为干净——
    /// 它们的结果本来就是聚合的，单个文件的改动不构成过期。
    ///
    /// 这里有意收窄：写过 `src/a.rs` 之后再 `grep` 整个 `src/` 理论上
    /// 会拿到过期结果。但把目录级调用也纳入 skip-list 等于任何一次写
    /// 之后所有搜索都失效，缓存基本作废。取舍是：**精确读走 skip-list，
    /// 聚合搜索接受轻微陈旧**——搜索结果本来就是给人定位用的线索。
    pub fn should_bypass(&self, input: &serde_json::Value) -> bool {
        match extract_target_path(input) {
            Some(path) => self.is_dirty(&path),
            None => false,
        }
    }

    pub fn dirty_count(&self) -> usize {
        self.dirty_paths.len()
    }
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    trimmed.strip_prefix("./").unwrap_or(trimmed).to_string()
}

/// `read_file` 缓存的额外校验：文件的 mtime + size 是否还和缓存时一致。
///
/// `base_commit` 只能保证 git 追踪的内容没变——agent 在自己 worktree 里
/// 改了未提交的文件时 commit 不动。这道校验补上那个缺口。
///
/// 格式 `mtime_nanos:size`。拿不到 metadata 时返回 `None`，调用方按 miss 处理。
pub fn file_freshness_stamp(path: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{mtime}:{}", meta.len()))
}

/// 命中时给模型看的前缀。带上生产者任务，模型能理解"这是别人已经查过的"。
pub fn hit_marker(producer_task_id: Option<&str>) -> String {
    match producer_task_id {
        Some(tid) => format!("{CACHE_HIT_MARKER_PREFIX} {tid}]\n"),
        None => format!("{CACHE_HIT_MARKER_PREFIX} another agent]\n"),
    }
}

/// 从 repo 根部的 manifest 文件推断构建/测试命令。
///
/// # 为什么值得单独做这一层
///
/// 仓库里已有的两处环境探测都答不上这个问题：`runtime_env` 只知道
/// `cargo` 这个**可执行文件在不在 PATH 上**，`detect_tech_stack` 只知道
/// 这是个 Rust 项目。"该敲哪条命令跑测试"没有任何地方回答，于是每个 agent
/// 各自试一遍——而它明明是全 mission 共享、一次就能定的事实。
///
/// 判据是 manifest 文件的存在性，**不执行任何命令**：seed 发生在 mission 启动
/// 的同步路径上，跑一次 `cargo --version` 就能拖慢所有人的启动。
///
/// 结论刻意标成"likely"：lock 文件能定包管理器，但定不了项目有没有自定义
/// script。给 agent 一个起点比给它一个假定的事实安全。
pub fn detect_build_facts(repo_root: &std::path::Path) -> Vec<(String, String)> {
    let has = |name: &str| repo_root.join(name).exists();
    let mut facts: Vec<(String, String)> = Vec::new();

    if has("Cargo.toml") {
        facts.push(("rust".into(), "build: `cargo build` / test: `cargo test`".into()));
    }
    if has("package.json") {
        // lock 文件是包管理器的唯一可靠信号：三家的 package.json 长得一样。
        let pm = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lockb") {
            "bun"
        } else {
            "npm"
        };
        facts.push((
            "node".into(),
            format!("package manager: `{pm}` (from lockfile); check package.json scripts for the real build/test targets"),
        ));
    }
    if has("Package.swift") {
        facts.push((
            "swift".into(),
            "build: `swift build` / test: `swift test`".into(),
        ));
    }
    if has("go.mod") {
        facts.push(("go".into(), "build: `go build ./...` / test: `go test ./...`".into()));
    }
    if has("pyproject.toml") || has("setup.py") {
        facts.push((
            "python".into(),
            "packaging via pyproject/setup.py; tests are usually `pytest`".into(),
        ));
    }
    if has("Makefile") {
        // Makefile 常常是项目真正的入口，即便底下还有 cargo/npm。
        facts.push((
            "make".into(),
            "a Makefile exists — prefer its targets over guessing raw toolchain commands".into(),
        ));
    }
    facts
}

/// mission 启动时把 [`detect_build_facts`] 的结果写进共享缓存。
///
/// 幂等：`upsert_exploration_cache` 对同 key 只加计数不覆盖，重启 mission
/// 重复调用不会产生重复行。失败只记日志——这是锦上添花，不该挡住 mission 启动。
pub fn seed_env_facts(db: &crate::db::Database, mission_id: &str, repo_root: &std::path::Path) {
    let facts = detect_build_facts(repo_root);
    if facts.is_empty() {
        return;
    }
    let seeded = facts.len();
    let result = db.with_conn(|conn| {
        for (key, payload) in &facts {
            let id = format!("cache-env-{mission_id}-{key}");
            crate::db::queries::upsert_exploration_cache(
                conn,
                &crate::db::queries::NewCacheEntry {
                    id: &id,
                    mission_id,
                    kind: KIND_ENV_FACT,
                    cache_key: key,
                    // env_fact 描述的是环境而非代码快照，不绑 base_commit。
                    base_commit: "",
                    tool_name: None,
                    payload,
                    digest: "",
                    producer_task_id: None,
                },
            )?;
        }
        Ok(())
    });
    match result {
        Ok(()) => tracing::debug!("seeded {seeded} env facts for mission {mission_id}"),
        Err(e) => tracing::warn!("env fact seeding failed for mission {mission_id}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fnv1a64_matches_reference_vectors() {
        // FNV-1a 64 的官方测试向量。写死是为了守住"跨版本稳定"这条——
        // 换了实现导致哈希变化会让全部历史缓存静默失效。
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn canonical_json_is_key_order_independent() {
        let a = json!({"path": "src", "limit": 10, "nested": {"b": 1, "a": 2}});
        let b = json!({"limit": 10, "nested": {"a": 2, "b": 1}, "path": "src"});
        assert_eq!(canonical_json(&a), canonical_json(&b));
    }

    #[test]
    fn canonical_json_preserves_array_order() {
        // 数组顺序是有语义的（比如 grep 的 glob 列表），不能排序。
        let a = json!({"globs": ["*.rs", "*.ts"]});
        let b = json!({"globs": ["*.ts", "*.rs"]});
        assert_ne!(canonical_json(&a), canonical_json(&b));
    }

    #[test]
    fn tool_memo_key_is_stable_across_field_order() {
        let k1 = tool_memo_key("grep", &json!({"pattern": "fn main", "path": "src"}));
        let k2 = tool_memo_key("grep", &json!({"path": "src", "pattern": "fn main"}));
        assert_eq!(k1, k2);
        assert!(k1.starts_with("grep:"));
    }

    #[test]
    fn tool_memo_key_differs_by_tool_and_input() {
        let base = json!({"path": "src"});
        assert_ne!(
            tool_memo_key("grep", &base),
            tool_memo_key("list_files", &base)
        );
        assert_ne!(
            tool_memo_key("grep", &base),
            tool_memo_key("grep", &json!({"path": "tests"}))
        );
    }

    #[test]
    fn pitfall_signature_collapses_worktree_paths_and_line_numbers() {
        // 这正是 postmortem §6.4 的场景：三个 tester 各自的 worktree 路径不同，
        // 报错行号也不同，但撞的是同一个坑。签名必须把它们归到一起。
        let a = "cargo test --manifest-path /tmp/wt-agent-1/Cargo.toml -- --test-threads 4";
        let b = "cargo test --manifest-path /tmp/wt-agent-77/Cargo.toml -- --test-threads 4";
        assert_eq!(pitfall_signature(a), pitfall_signature(b));
    }

    #[test]
    fn pitfall_signature_keeps_the_final_path_component() {
        // 路径要抹，但 `Cargo.toml` 和 `package.json` 是两个不同的坑。
        let a = pitfall_signature("cargo build --manifest-path /x/Cargo.toml");
        let b = pitfall_signature("cargo build --manifest-path /x/package.json");
        assert_ne!(a, b);
        assert!(a.contains("Cargo.toml"));
    }

    #[test]
    fn pitfall_signature_distinguishes_genuinely_different_commands() {
        assert_ne!(
            pitfall_signature("cargo build"),
            pitfall_signature("cargo test")
        );
    }

    #[test]
    fn pitfall_signature_normalizes_whitespace() {
        assert_eq!(
            pitfall_signature("cargo   build  --release"),
            pitfall_signature("cargo build --release")
        );
    }

    #[test]
    fn tail_bytes_keeps_the_end_and_marks_truncation() {
        let long = "a".repeat(100);
        let out = tail_bytes(&long, 10);
        assert!(out.starts_with('…'));
        assert!(out.ends_with("aaaa"));
        assert!(out.len() < long.len());
    }

    #[test]
    fn tail_bytes_passes_short_text_through_unchanged() {
        assert_eq!(tail_bytes("boom", 100), "boom");
    }

    #[test]
    fn tail_bytes_does_not_split_multibyte_characters() {
        let text = "错误".repeat(50);
        let out = tail_bytes(&text, 10);
        // 能取到 &str 就说明没切碎 UTF-8（切碎会在 slice 时 panic）。
        assert!(out.chars().count() > 1);
    }

    #[test]
    fn scope_bypasses_reads_of_paths_this_agent_wrote() {
        let mut scope = AgentCacheScope::new();
        scope.mark_written("src/lib.rs");

        assert!(scope.should_bypass(&json!({"path": "src/lib.rs"})));
        assert!(!scope.should_bypass(&json!({"path": "src/other.rs"})));
    }

    #[test]
    fn scope_normalizes_dot_slash_prefix() {
        let mut scope = AgentCacheScope::new();
        scope.mark_written("./src/lib.rs");
        assert!(scope.should_bypass(&json!({"file_path": "src/lib.rs"})));
    }

    #[test]
    fn scope_lets_directory_level_calls_through() {
        // 有意的取舍：写过一个文件之后仍允许目录级搜索命中缓存。
        // 见 `should_bypass` 的文档注释。
        let mut scope = AgentCacheScope::new();
        scope.mark_written("src/lib.rs");
        assert!(!scope.should_bypass(&json!({"pattern": "fn main"})));
    }

    #[test]
    fn scope_recognizes_all_path_field_aliases() {
        let mut scope = AgentCacheScope::new();
        scope.mark_written("a.rs");
        for key in ["path", "file_path", "filePath", "notebook_path"] {
            assert!(
                scope.should_bypass(&json!({ key: "a.rs" })),
                "alias `{key}` not recognized"
            );
        }
    }

    #[test]
    fn extract_target_path_ignores_blank_values() {
        assert_eq!(extract_target_path(&json!({"path": "   "})), None);
        assert_eq!(extract_target_path(&json!({})), None);
    }

    #[test]
    fn only_read_only_exploration_tools_are_memoizable() {
        assert!(is_memoizable_tool("grep"));
        assert!(is_memoizable_tool("read_file"));
        // 写工具和 shell 一律不进 tool_memo——它们的结果依赖 worktree 状态。
        assert!(!is_memoizable_tool("shell_exec"));
        assert!(!is_memoizable_tool("write_file"));
        assert!(!is_memoizable_tool("edit_file"));
    }

    #[test]
    fn hit_marker_names_the_producing_task_when_known() {
        assert!(hit_marker(Some("task-7")).contains("task-7"));
        assert!(hit_marker(None).contains("another agent"));
    }

    #[test]
    fn freshness_stamp_changes_when_the_file_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "one").expect("write");
        let first = file_freshness_stamp(&path).expect("stamp");

        std::fs::write(&path, "one plus more").expect("rewrite");
        let second = file_freshness_stamp(&path).expect("stamp");

        assert_ne!(first, second, "size change must change the stamp");
    }

    #[test]
    fn freshness_stamp_is_none_for_missing_files() {
        assert_eq!(
            file_freshness_stamp(std::path::Path::new("/nonexistent/nope.txt")),
            None
        );
    }

    #[test]
    fn ordinary_tool_output_is_cacheable() {
        assert!(is_cacheable_tool_output("src/main.rs\nsrc/lib.rs", None));
    }

    #[test]
    fn unchanged_stub_is_never_cached() {
        // 这条最要紧：stub 说的是"内容跟你上次读的一样"，对另一个 agent
        // 是彻底的假话——它没有"上次"可以复用。
        let stub = json!({
            "file_unchanged_since_last_read": true,
            "path": "src/lib.rs",
            "hint": "Reuse the previous read output.",
        })
        .to_string();
        assert!(!is_cacheable_tool_output(&stub, None));
    }

    #[test]
    fn text_merely_mentioning_the_stub_key_is_still_cacheable() {
        // 廉价子串预筛之后还要真解析：grep 到这个标识符的源码不该被误杀。
        let grep_output = "src/tools/executor.rs:441: \"file_unchanged_since_last_read\": true,";
        assert!(is_cacheable_tool_output(grep_output, None));
    }

    #[test]
    fn evidence_read_ref_is_never_cached() {
        // evidence root 跟着 worktree 走，路径引用换个 agent 就是死链。
        let meta = json!({"kind": "evidence_read_ref", "path": ".evidence/a/out.txt"});
        assert!(!is_cacheable_tool_output("see .evidence/a/out.txt", Some(&meta)));
    }

    #[test]
    fn oversized_and_empty_payloads_are_rejected() {
        let huge = "x".repeat(TOOL_MEMO_MAX_PAYLOAD_BYTES + 1);
        assert!(!is_cacheable_tool_output(&huge, None));
        assert!(!is_cacheable_tool_output("", None));
    }

    // ---- env_fact seeding ----

    #[test]
    fn build_facts_are_empty_for_an_unrecognized_repo() {
        // 猜不出来就不猜。写一条错的构建命令比什么都不写更糟——
        // agent 会先照着试，失败后还得先推翻这条"事实"。
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("README.md"), "hi").expect("write");
        assert!(detect_build_facts(dir.path()).is_empty());
    }

    #[test]
    fn build_facts_identify_rust_and_swift_projects() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Cargo.toml"), "[package]").expect("write");
        std::fs::write(dir.path().join("Package.swift"), "// swift-tools").expect("write");

        let facts = detect_build_facts(dir.path());
        let rendered = facts
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("cargo test"), "{rendered}");
        assert!(rendered.contains("swift test"), "{rendered}");
    }

    #[test]
    fn package_manager_comes_from_the_lockfile_not_the_manifest() {
        // 三家的 package.json 长得一模一样，只有 lock 文件能定。
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("package.json"), "{}").expect("write");
        std::fs::write(dir.path().join("pnpm-lock.yaml"), "").expect("write");

        let facts = detect_build_facts(dir.path());
        let node = facts
            .iter()
            .find(|(k, _)| k == "node")
            .expect("node fact")
            .1
            .clone();
        assert!(node.contains("`pnpm`"), "{node}");
        assert!(node.contains("lockfile"), "{node}");
    }

    #[test]
    fn npm_is_the_fallback_when_no_lockfile_narrows_it_down() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("package.json"), "{}").expect("write");

        let facts = detect_build_facts(dir.path());
        assert!(facts.iter().any(|(_, v)| v.contains("npm")));
    }

    #[test]
    fn seeding_is_idempotent_across_mission_restarts() {
        // 重启 mission 会再走一次 start_mission；重复 seed 不该产生重复行。
        let db = crate::db::Database::open_in_memory().expect("db");
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO missions (id, title, description, repo_path, status)
                 VALUES ('m1', 'M', 'D', '/tmp/r', 'running')",
                [],
            )?;
            Ok(())
        })
        .expect("seed mission");

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Cargo.toml"), "[package]").expect("write");

        seed_env_facts(&db, "m1", dir.path());
        seed_env_facts(&db, "m1", dir.path());

        let entries = db
            .with_conn(|conn| {
                crate::db::queries::list_exploration_cache_by_kind(conn, "m1", KIND_ENV_FACT, 0)
            })
            .expect("list");
        assert_eq!(entries.len(), 1, "second seed must not duplicate the row");
        assert_eq!(entries[0].cache_key, "rust");
    }
}
