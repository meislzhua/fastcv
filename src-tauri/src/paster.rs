//! 粘贴流程（doc/03 §5）：权限检查 → 备份剪贴板 → 写入 → 等待 → 注入粘贴键 → 等待 → 条件恢复。
//!
//! 流程在常驻 tokio 任务里**串行**执行：请求先进队列，前一条注入完毕并等够间隔后才轮到下一条。
//! 所以连按两次热键会依次粘贴两条内容，不会互相踩踏剪贴板。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, mpsc};

/// 注入粘贴键之后、再次改动剪贴板（恢复，或写下一条）之前至少等待的毫秒数，
/// 给目标应用留出读取剪贴板的时间；用户设置的 `restore_delay_ms` 更大时以设置为准。
pub const MIN_GAP_AFTER_INJECT_MS: u64 = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteSettings {
    pub restore_clipboard: bool,
    pub paste_delay_ms: u64,
    pub restore_delay_ms: u64,
}

impl PasteSettings {
    /// 注入之后到再次改动剪贴板之间的间隔。
    fn gap(&self) -> Duration {
        Duration::from_millis(self.restore_delay_ms.max(MIN_GAP_AFTER_INJECT_MS))
    }
}

impl Default for PasteSettings {
    fn default() -> Self {
        Self {
            restore_clipboard: true,
            paste_delay_ms: 80,
            restore_delay_ms: 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteRequest {
    /// 触发时已针对当时的条目组装好的最终文本。
    pub text: String,
    pub settings: PasteSettings,
    /// 触发时已按「粘贴后切换到下一条」前进过：`(文件, 原条目下标)`，粘贴失败时用它把位置退回去。
    pub origin: Option<(PathBuf, usize)>,
}

/// 粘贴没能执行的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteError {
    /// 没有「辅助功能」权限，未执行（剪贴板未被改动）。
    Denied,
    Failed(String),
}

/// 系统剪贴板 + 按键注入 + 权限，合成一个 trait 方便整体加锁与替换。
pub trait Paster: Send {
    fn can_post(&self) -> bool;
    fn get_text(&mut self) -> Result<String, String>;
    fn set_text(&mut self, text: &str) -> Result<(), String>;
    /// 注入粘贴快捷键：macOS ⌘V，其他平台 Ctrl+V。
    fn paste(&mut self) -> Result<(), String>;
    /// 启动后预热（提前创建句柄等）。失败不算错误：之后首次使用时会再试。
    fn warm_up(&mut self) {}
}

/// 一次粘贴分为「注入粘贴键」之前（[`PasteJob::start`]）与之后（[`PasteJob::finish`]）两个阶段，
/// 中间由调用方等够恢复延时——期间如果已经有下一条在排队，就不必再恢复剪贴板，
/// 而是把备份交给下一条（[`PasteJob::into_backup`]）：下一条结束后要恢复的是用户最初的
/// 剪贴板内容，而不是我们写入的文本。
#[must_use]
pub struct PasteJob {
    backup: Option<String>,
    text: String,
}

impl PasteJob {
    /// 权限检查 → 备份 → 写入 → 等 `paste_delay_ms` → 注入粘贴键。
    ///
    /// `backup` 是上一条留下来的备份：外层 `None` 表示需要现在读取剪贴板，
    /// 内层 `None` 表示已经试过、读不到文本（例如剪贴板里是图片），不必再读。
    pub async fn start(
        paster: &mut dyn Paster,
        text: &str,
        settings: &PasteSettings,
        backup: Option<Option<String>>,
    ) -> Result<Self, PasteError> {
        // 0. 权限检查：未授权时系统会悄悄丢弃 ⌘V，照常执行只会把剪贴板换掉却什么也没粘出来
        if !paster.can_post() {
            return Err(PasteError::Denied);
        }
        // 1. 备份
        let backup = match backup {
            Some(b) => b.filter(|_| settings.restore_clipboard),
            None if settings.restore_clipboard => paster.get_text().ok(),
            None => None,
        };
        // 2. 写入
        if let Err(e) = paster.set_text(text) {
            return Err(PasteError::Failed(format!("写入剪贴板失败：{e}")));
        }
        tokio::time::sleep(Duration::from_millis(settings.paste_delay_ms)).await;
        // 3. 注入粘贴键
        if let Err(e) = paster.paste() {
            return Err(PasteError::Failed(format!("模拟粘贴键失败：{e}")));
        }
        Ok(Self {
            backup,
            text: text.to_string(),
        })
    }

    /// 注入完成、等够恢复延时之后调用。`restore` 为 true 且剪贴板仍是我们的文本时恢复，
    /// 避免覆盖用户随后复制的内容。
    pub fn finish(self, paster: &mut dyn Paster, restore: bool) {
        let Some(backup) = self.backup.filter(|_| restore) else {
            return;
        };
        if let Ok(current) = paster.get_text()
            && current == self.text
        {
            let _ = paster.set_text(&backup);
        }
    }

    /// 不恢复剪贴板，把备份原样交给下一条请求。
    pub fn into_backup(self) -> Option<String> {
        self.backup
    }
}

/// 一次性执行完整时序（等待也包含在内）。
pub async fn perform(
    paster: &mut dyn Paster,
    text: &str,
    settings: &PasteSettings,
) -> Result<(), PasteError> {
    let job = PasteJob::start(paster, text, settings, None).await?;
    tokio::time::sleep(Duration::from_millis(settings.restore_delay_ms)).await;
    job.finish(paster, true);
    Ok(())
}

/// Core 侧的投递口。
pub trait PasteQueue: Send + Sync {
    fn submit(&self, req: PasteRequest);
}

/// 粘贴没能执行时调用（回到主线程执行），用于把触发时已前进的位置退回去。
pub type PasteFailed = Arc<dyn Fn(PasteRequest) + Send + Sync>;

struct PasteState {
    paster: Box<dyn Paster>,
    /// 上一次注入粘贴键的时刻
    last_injected: Option<Instant>,
}

pub struct PasteWorker {
    state: Mutex<PasteState>,
    on_failed: PasteFailed,
}

impl PasteWorker {
    pub fn new(paster: Box<dyn Paster>, on_failed: PasteFailed) -> Self {
        Self {
            state: Mutex::new(PasteState {
                paster,
                last_injected: None,
            }),
            on_failed,
        }
    }

    /// 处理一条请求：先等够上一次注入后的间隔，再写入剪贴板并注入粘贴键。
    /// 成功时返回待收尾的 `PasteJob`（由调用方等够恢复延时后交给 [`Self::finish`]）。
    pub async fn begin(
        &self,
        req: &PasteRequest,
        backup: Option<Option<String>>,
    ) -> Result<PasteJob, PasteError> {
        let mut state = self.state.lock().await;
        if let Some(last) = state.last_injected {
            let since = last.elapsed();
            if since < req.settings.gap() {
                tokio::time::sleep(req.settings.gap() - since).await;
            }
        }
        match PasteJob::start(&mut *state.paster, &req.text, &req.settings, backup).await {
            Ok(job) => {
                state.last_injected = Some(Instant::now());
                Ok(job)
            }
            Err(e) => Err(e),
        }
    }

    /// 启动后预热：提前创建剪贴板 / 按键注入的句柄，首次粘贴不必再付这笔开销。
    pub async fn warm_up(&self) {
        let mut state = self.state.lock().await;
        state.paster.warm_up();
    }

    /// 收尾：`restore` 为 true 时按条件恢复剪贴板。
    pub async fn finish(&self, job: PasteJob, restore: bool) {
        let mut state = self.state.lock().await;
        job.finish(&mut *state.paster, restore);
    }

    /// 上一条没来得及恢复的备份，在这一条失败时直接写回剪贴板。
    async fn restore_now(&self, backup: String) {
        let mut state = self.state.lock().await;
        let _ = state.paster.set_text(&backup);
    }

    fn failed(&self, req: PasteRequest) {
        (self.on_failed)(req);
    }
}

/// 经 channel 投递；任务已退出时静默丢弃。
pub struct ChannelPasteQueue {
    tx: mpsc::UnboundedSender<PasteRequest>,
}

impl ChannelPasteQueue {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<PasteRequest>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Self { tx }), rx)
    }
}

impl PasteQueue for ChannelPasteQueue {
    fn submit(&self, req: PasteRequest) {
        let _ = self.tx.send(req);
    }
}

/// 常驻任务：按先后顺序逐条处理粘贴请求。
pub async fn run_loop(mut rx: mpsc::UnboundedReceiver<PasteRequest>, worker: Arc<PasteWorker>) {
    // 上一条跳过恢复时留下来的备份
    let mut carried: Option<Option<String>> = None;
    while let Some(req) = rx.recv().await {
        let backup = carried.clone();
        let job = match worker.begin(&req, backup.clone()).await {
            Ok(job) => job,
            Err(PasteError::Denied) => {
                log::warn!("没有模拟按键权限，未执行粘贴");
                if let Some(b) = backup.flatten() {
                    worker.restore_now(b).await;
                }
                worker.failed(req);
                continue;
            }
            Err(PasteError::Failed(e)) => {
                log::error!("粘贴失败：{e}");
                if let Some(b) = backup.flatten() {
                    worker.restore_now(b).await;
                }
                worker.failed(req);
                continue;
            }
        };
        carried = None;
        tokio::time::sleep(req.settings.gap()).await;
        // 已经有下一条在排队：剪贴板马上又会被覆盖，不必先恢复成粘贴前的内容
        if rx.is_empty() {
            worker.finish(job, true).await;
        } else {
            carried = Some(job.into_backup());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePaster;

    fn settings(restore: bool) -> PasteSettings {
        PasteSettings {
            restore_clipboard: restore,
            paste_delay_ms: 0,
            restore_delay_ms: 0,
        }
    }

    fn req(text: &str, origin: Option<(&str, usize)>) -> PasteRequest {
        PasteRequest {
            text: text.into(),
            settings: settings(true),
            origin: origin.map(|(p, i)| (PathBuf::from(p), i)),
        }
    }

    /// P-1 时序：备份 → 写入 → 注入 → 条件恢复。
    #[tokio::test]
    async fn p1_sequence_and_restore() {
        let mut p = FakePaster::new("旧内容");
        let state = p.state();
        let out = perform(&mut p, "新内容", &settings(true)).await;
        assert_eq!(out, Ok(()));
        let st = state.lock().unwrap();
        assert_eq!(
            st.log,
            vec!["get", "set:新内容", "paste", "get", "set:旧内容"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        assert_eq!(st.clipboard.as_deref(), Some("旧内容"));
    }

    /// P-2 关闭恢复开关：不备份也不恢复。
    #[tokio::test]
    async fn p2_no_restore() {
        let mut p = FakePaster::new("旧内容");
        let state = p.state();
        let out = perform(&mut p, "新内容", &settings(false)).await;
        assert_eq!(out, Ok(()));
        let st = state.lock().unwrap();
        assert_eq!(st.log, vec!["set:新内容".to_string(), "paste".to_string()]);
        assert_eq!(st.clipboard.as_deref(), Some("新内容"));
    }

    /// P-3 剪贴板已被用户新复制的内容替换时不恢复。
    #[tokio::test]
    async fn p3_keep_user_copy() {
        let mut p = FakePaster::new("旧内容");
        let state = p.state();
        p.user_copies_before_check = Some("用户复制的新内容".to_string());
        let out = perform(&mut p, "新内容", &settings(true)).await;
        assert_eq!(out, Ok(()));
        let st = state.lock().unwrap();
        assert_eq!(st.clipboard.as_deref(), Some("用户复制的新内容"));
        assert_eq!(
            st.log.last().unwrap(),
            "get",
            "检查后发现不是我们的文本，不再写入"
        );
    }

    /// P-4 无权限：不写剪贴板、不注入。
    #[tokio::test]
    async fn p4_denied() {
        let mut p = FakePaster::new("旧内容");
        p.can_post = false;
        let state = p.state();
        let out = perform(&mut p, "新内容", &settings(true)).await;
        assert_eq!(out, Err(PasteError::Denied));
        let st = state.lock().unwrap();
        assert_eq!(st.clipboard.as_deref(), Some("旧内容"));
        assert!(st.log.is_empty());
    }

    /// P-5 写入 / 注入失败返回 Failed；备份时读不到文本则跳过恢复。
    #[tokio::test]
    async fn p5_failures() {
        let mut p = FakePaster::new("");
        p.fail_set = true;
        assert!(matches!(
            perform(&mut p, "x", &settings(false)).await,
            Err(PasteError::Failed(_))
        ));
        let mut p = FakePaster::new("");
        p.fail_paste = true;
        assert!(matches!(
            perform(&mut p, "x", &settings(false)).await,
            Err(PasteError::Failed(_))
        ));
        // 剪贴板里不是文本（例如图片）：备份读不到 → 粘贴照常，只是不恢复
        let mut p = FakePaster::new("");
        p.fail_get = true;
        let state = p.state();
        assert_eq!(perform(&mut p, "x", &settings(true)).await, Ok(()));
        assert_eq!(
            state.lock().unwrap().log,
            vec!["get".to_string(), "set:x".to_string(), "paste".to_string()]
        );
    }

    fn failing_worker(
        paster: FakePaster,
        failed: &Arc<std::sync::Mutex<Vec<PasteRequest>>>,
    ) -> Arc<PasteWorker> {
        let f = failed.clone();
        Arc::new(PasteWorker::new(
            Box::new(paster),
            Arc::new(move |r| f.lock().unwrap().push(r)),
        ))
    }

    /// P-6 连按两次：两条请求依次写入并注入；下一条已在排队时不再多做一次恢复。
    #[tokio::test(start_paused = true)]
    async fn p6_queue_runs_in_order() {
        let p = FakePaster::new("旧内容");
        let state = p.state();
        let failed: Arc<std::sync::Mutex<Vec<PasteRequest>>> = Arc::default();
        let worker = failing_worker(p, &failed);
        let (queue, rx) = ChannelPasteQueue::new();
        queue.submit(req("第一条", None));
        queue.submit(req("第二条", None));
        drop(queue);
        let start = tokio::time::Instant::now();
        run_loop(rx, worker).await;
        assert!(failed.lock().unwrap().is_empty());
        // 两次注入之后各等够一个间隔
        assert!(start.elapsed() >= Duration::from_millis(2 * MIN_GAP_AFTER_INJECT_MS));
        let st = state.lock().unwrap();
        assert_eq!(
            st.log,
            [
                "get",
                "set:第一条",
                "paste",
                "set:第二条",
                "paste",
                "get",
                "set:旧内容"
            ]
            .map(String::from)
        );
        // 中间跳过了第一条的恢复：第二条结束后恢复的仍是用户最初的内容，而不是我们写入的第一条
        assert_eq!(st.clipboard.as_deref(), Some("旧内容"));
    }

    /// P-6b 用户把恢复延时调得比最小间隔大：两次注入之间等够恢复延时。
    #[tokio::test(start_paused = true)]
    async fn p6b_honors_restore_delay() {
        let mut p = FakePaster::new("");
        p.fail_get = true;
        let failed: Arc<std::sync::Mutex<Vec<PasteRequest>>> = Arc::default();
        let worker = failing_worker(p, &failed);
        let mut first = req("第一条", None);
        first.settings.restore_delay_ms = 900;
        let mut second = req("第二条", None);
        second.settings.restore_delay_ms = 900;
        let (queue, rx) = ChannelPasteQueue::new();
        queue.submit(first);
        queue.submit(second);
        drop(queue);
        let start = tokio::time::Instant::now();
        run_loop(rx, worker).await;
        assert!(start.elapsed() >= Duration::from_millis(2 * 900));
    }

    /// P-7 写入失败 / 无权限：不注入，并通知 Core 回退位置。
    #[tokio::test]
    async fn p7_failure_notifies() {
        let mut p = FakePaster::new("");
        p.fail_set = true;
        let failed: Arc<std::sync::Mutex<Vec<PasteRequest>>> = Arc::default();
        let worker = failing_worker(p, &failed);
        let outcome = match worker.begin(&req("x", Some(("/a.json", 3))), None).await {
            Ok(_) => panic!("写入失败应当返回错误"),
            Err(e) => e,
        };
        assert_eq!(
            outcome,
            PasteError::Failed("写入剪贴板失败：写入失败".into())
        );

        let mut p = FakePaster::new("");
        p.can_post = false;
        let worker = failing_worker(p, &failed);
        let (queue, rx) = ChannelPasteQueue::new();
        queue.submit(req("x", Some(("/a.json", 3))));
        queue.submit(req("y", None));
        drop(queue);
        run_loop(rx, worker).await;
        let failed = failed.lock().unwrap();
        assert_eq!(failed.len(), 2);
        assert_eq!(failed[0].origin, Some((PathBuf::from("/a.json"), 3)));
        assert_eq!(failed[1].origin, None);
    }
}
