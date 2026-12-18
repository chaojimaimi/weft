//! v1.8.2: Block diagnose AI controller.
//!
//! Bridges the block view and `AiState::spawn_diagnose`. When the user
//! triggers a diagnose (via the header button or `Action::DiagnoseBlock`),
//! the block's command/output/exit_code/cwd are pulled from the terminal's
//! `BlockTracker` and passed to the AI backend. Results are routed back
//! through `poll_ai_results` → `AiResultEvent::Diagnose` →
//! `block_diagnose_state`.

use crate::ai::DiagnosePrompt;
use crate::app_state::BlockDiagnoseState;
use weft_core::blocks::continuation::{classify_exit, ExitClass};
use weft_core::blocks::BlockId;

impl crate::App {
    /// v1.8.2: Diagnose the block currently under the mouse cursor (or the
    /// selected block if no hover). Pulls the block's data from the active
    /// terminal's `BlockTracker`, constructs a `DiagnosePrompt`, and spawns
    /// an AI request. No-op when AI is not configured, the block doesn't
    /// exist, or the block isn't a failure — skips non-Failed blocks
    /// (success / cancel / orphan; PLAN_v1.13.16).
    pub(crate) fn spawn_block_diagnose_from_hover(&mut self) {
        if !self.ai_state.is_configured() {
            tracing::debug!("AI not configured; DiagnoseBlock ignored");
            return;
        }

        // Prefer the hovered block; fall back to the selected block.
        let target = self
            .interaction
            .block_hovered
            .or(self.interaction.block_selected);

        let Some(block_id) = target else {
            tracing::debug!("no block hovered/selected; DiagnoseBlock ignored");
            return;
        };

        self.spawn_block_diagnose(block_id);
    }

    /// v1.8.2: Spawn a diagnose request for a specific block by id.
    /// Looks up the block in the active terminal's session blocks, builds
    /// a `DiagnosePrompt`, and calls `AiState::spawn_diagnose`. Stores the
    /// pending request id in `block_diagnose_state` so `poll_ai_results`
    /// can route the result back.
    pub(crate) fn spawn_block_diagnose(&mut self, block_id: BlockId) {
        if !self.ai_state.is_configured() {
            return;
        }

        // Find the block in the active terminal's session blocks.
        let Some(block) = self.sessions.active().and_then(|tab| {
            // T10 P1: the found block borrows the terminal, so it is
            // cloned inside the guard scope (same .cloned() as before).
            tab.with_terminal(|t| {
                t.block_tracker()
                    .session_blocks()
                    .iter()
                    .find(|b| b.id == block_id)
                    .cloned()
            })
            .flatten()
        }) else {
            tracing::warn!(?block_id, "block not found for diagnose");
            return;
        };

        // PLAN_v1.13.16: only diagnose ExitClass::Failed — Ctrl-C (130) and
        // SIGPIPE (141) are user/pipeline cancels (ExitClass::Cancelled),
        // not failures worth an AI diagnosis; None is an orphan block.
        let Some(exit_code) = block.exit_code else {
            tracing::debug!(?block_id, "block has no exit code; skipping diagnose");
            return;
        };
        if classify_exit(Some(exit_code)) != ExitClass::Failed {
            tracing::debug!(?block_id, exit_code, "non-Failed exit; skipping diagnose");
            return;
        }

        // If there's already a pending request for this block, cancel it
        // before spawning a new one.
        if let Some(state) = self.block_diagnose_state.get(&block_id) {
            if let Some(id) = state.pending_id {
                self.ai_state.cancel(id);
            }
        }

        let prompt = DiagnosePrompt {
            command: block.command.clone(),
            output: block.output.to_string(),
            exit_code,
            cwd: block.cwd.clone().unwrap_or_default(),
        };

        if let Some(id) = self.ai_state.spawn_diagnose(prompt) {
            self.block_diagnose_state.insert(
                block_id,
                BlockDiagnoseState {
                    pending_id: Some(id),
                    result: None,
                },
            );
            self.request_redraw();
        }
    }

    /// v1.8.2: Close the diagnose panel for a block and cancel any pending
    /// request. Called when the user clicks the panel's close button.
    pub(crate) fn close_block_diagnose(&mut self, block_id: BlockId) {
        if let Some(state) = self.block_diagnose_state.remove(&block_id) {
            if let Some(id) = state.pending_id {
                self.ai_state.cancel(id);
            }
            self.request_redraw();
        }
    }

    /// v1.8.2: Clear all diagnose state (e.g. when switching tabs or closing
    /// the terminal). Cancels all pending requests.
    #[allow(dead_code)]
    pub(crate) fn clear_all_block_diagnose(&mut self) {
        if self.block_diagnose_state.is_empty() {
            return;
        }
        // Cancel only the diagnose-related pending requests. We can't easily
        // distinguish diagnose ids from command-gen ids in AiState's flat
        // cancellation map, so we cancel all — the palette's AiCommand mode
        // is closed when switching tabs anyway.
        self.ai_state.cancel_all();
        self.block_diagnose_state.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weft_core::config::AiConfig;

    /// PLAN_v1.13.16 评审补测(消费方判别 b):AI 诊断的触发门
    /// (`spawn_block_diagnose` :72-79)只认 `ExitClass::Failed` ——
    /// Ctrl-C(130)/SIGPIPE(141)与孤儿(None)块绝不能把命令/输出送进
    /// AI 请求,即便用户显式开启了 AI(provider 配置好)并打开了自动诊断
    /// 开关(`AiConfig::enable_error_diagnosis`,默认关)。
    ///
    /// 单测只能钉到门谓词 + 其运行前置(显式开启后的已配置 AiState):
    /// `App` 持有 `EventLoopProxy`(无法在测试中构造 —— 见
    /// close_confirmation.rs / app_state/tests.rs 的同类说明),端到端断言
    /// 需要 App 级测试基建;谓词漂移由真值表
    /// (`classify_exit_truth_table*`)与本测试共同钉死。
    #[test]
    fn cancelled_exits_cannot_pass_the_diagnose_spawn_gate() {
        for cancelled in [130, 141] {
            assert_ne!(
                classify_exit(Some(cancelled)),
                ExitClass::Failed,
                "exit {cancelled} is user/pipeline cancel — must never reach the AI"
            );
        }
        assert_ne!(
            classify_exit(None),
            ExitClass::Failed,
            "orphan blocks never diagnose"
        );
        // 对照:真失败仍通过同一道门。
        assert_eq!(classify_exit(Some(1)), ExitClass::Failed);

        // 门的前置:显式开启 provider + 自动诊断开关(默认关 → 测试显式开)
        // 后 AiState 可离线构建(spawn 本身需要 tokio runtime,不在此触达;
        // 分类门在 spawn 之前,谓词即上面的断言)。
        let enabled = AiConfig {
            provider: Some("ollama".to_string()),
            model: Some("test-model".to_string()),
            enable_error_diagnosis: true,
            ..AiConfig::default()
        };
        assert!(enabled.is_configured());
        let state = crate::ai::AiState::new_with_waker(enabled, None);
        assert!(
            state.is_configured(),
            "explicitly-enabled AI must build offline"
        );
    }
}
