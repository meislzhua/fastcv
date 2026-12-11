//! 系统通知：合并连按（只弹最后一条）+ 后台任务发送，不拖慢热键回调。

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

/// 实际弹通知的平台实现。
pub trait Notifier: Send + Sync {
    fn show(&self, title: &str, body: &str) -> Result<(), String>;
    /// 所用通知方式的说明（展示在设置区）。
    fn backend_name(&self) -> &'static str;
}

/// Core 侧的投递口。
pub trait NotifyQueue: Send + Sync {
    fn submit(&self, title: String, body: String);
    fn backend_name(&self) -> &'static str;
}

/// 收到请求后先等这么久，期间来的新请求替换旧的。
pub const DEBOUNCE: Duration = Duration::from_millis(120);

/// 经 channel 投递给常驻的通知任务。
pub struct ChannelNotifyQueue {
    tx: mpsc::UnboundedSender<(String, String)>,
    backend: &'static str,
}

impl ChannelNotifyQueue {
    pub fn new(backend: &'static str) -> (Arc<Self>, mpsc::UnboundedReceiver<(String, String)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Self { tx, backend }), rx)
    }
}

impl NotifyQueue for ChannelNotifyQueue {
    fn submit(&self, title: String, body: String) {
        // 通知任务已退出时静默丢弃：通知失败不影响主流程
        let _ = self.tx.send((title, body));
    }

    fn backend_name(&self) -> &'static str {
        self.backend
    }
}

/// 常驻任务：合并 120 ms 内的请求，只发送最后一条；发送失败只记日志。
pub async fn run_loop(
    mut rx: mpsc::UnboundedReceiver<(String, String)>,
    notifier: Arc<dyn Notifier>,
) {
    while let Some((title, body)) = rx.recv().await {
        let (title, body) = debounce(&mut rx, title, body).await;
        if let Err(e) = notifier.show(&title, &body) {
            log::warn!("系统通知发送失败：{e}");
        }
    }
}

async fn debounce(
    rx: &mut mpsc::UnboundedReceiver<(String, String)>,
    mut title: String,
    mut body: String,
) -> (String, String) {
    let deadline = tokio::time::Instant::now() + DEBOUNCE;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return (title, body),
            next = rx.recv() => match next {
                Some((t, b)) => {
                    title = t;
                    body = b;
                }
                None => return (title, body),
            },
        }
    }
}

/// 把一个字段值压成单行并按字符截断（通知里不显示长文本）。
pub fn truncate_line(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect::<String>() + "…";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingNotifier {
        shown: Mutex<Vec<(String, String)>>,
    }

    impl Notifier for RecordingNotifier {
        fn show(&self, title: &str, body: &str) -> Result<(), String> {
            self.shown.lock().unwrap().push((title.into(), body.into()));
            Ok(())
        }
        fn backend_name(&self) -> &'static str {
            "fake"
        }
    }

    /// NF-1 连续触发只显示最后一条。
    #[tokio::test]
    async fn nf1_debounce_keeps_last() {
        let notifier = Arc::new(RecordingNotifier::default());
        let (queue, rx) = ChannelNotifyQueue::new("fake");
        let n = notifier.clone();
        tokio::spawn(run_loop(rx, n));
        for i in 1..=3 {
            queue.submit(format!("t{i}"), format!("b{i}"));
        }
        tokio::time::sleep(DEBOUNCE * 3).await;
        let shown = notifier.shown.lock().unwrap().clone();
        assert_eq!(shown, vec![("t3".to_string(), "b3".to_string())]);
    }

    /// NF-2 隔开发出的各自显示。
    #[tokio::test]
    async fn nf2_separate_bursts() {
        let notifier = Arc::new(RecordingNotifier::default());
        let (queue, rx) = ChannelNotifyQueue::new("fake");
        let n = notifier.clone();
        tokio::spawn(run_loop(rx, n));
        queue.submit("a".into(), "a".into());
        tokio::time::sleep(DEBOUNCE * 3).await;
        queue.submit("b".into(), "b".into());
        tokio::time::sleep(DEBOUNCE * 3).await;
        let shown = notifier.shown.lock().unwrap().clone();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].0, "b");
    }

    /// NF-3 发送失败不中断通知任务。
    #[tokio::test]
    async fn nf3_failure_does_not_stop_loop() {
        struct Flaky;
        impl Notifier for Flaky {
            fn show(&self, _t: &str, _b: &str) -> Result<(), String> {
                Err("boom".into())
            }
            fn backend_name(&self) -> &'static str {
                "flaky"
            }
        }
        // 第一次失败后任务仍存活：channel 未断开，第二次仍能被消费
        let (queue, rx) = ChannelNotifyQueue::new("flaky");
        let handle = tokio::spawn(run_loop(rx, Arc::new(Flaky)));
        queue.submit("a".into(), "a".into());
        tokio::time::sleep(DEBOUNCE * 2).await;
        queue.submit("b".into(), "b".into());
        tokio::time::sleep(DEBOUNCE * 2).await;
        assert!(!handle.is_finished(), "任务仍在运行");
    }

    /// NF-4 字段压成单行并截断。
    #[test]
    fn nf4_truncate_line() {
        assert_eq!(truncate_line("a\nb\r\n c ", 10), "a b c");
        let long = "x".repeat(150);
        let cut = truncate_line(&long, 100);
        assert_eq!(cut.chars().count(), 101);
        assert!(cut.ends_with('…'));
    }

    /// NF-5 通知任务退出后 submit 不 panic。
    #[test]
    fn nf5_submit_after_close() {
        let (queue, rx) = ChannelNotifyQueue::new("fake");
        drop(rx);
        queue.submit("t".into(), "b".into());
        assert_eq!(queue.backend_name(), "fake");
    }
}
